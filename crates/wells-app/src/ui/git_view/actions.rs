use std::collections::BTreeMap;

use gpui::Context;

use super::super::WellsAppView;
use super::{GitMode, Pending};
use crate::keymap::ShortcutAction;
use crate::review::{
    CommitRequest, GitOp, HistoryOp, LogScope, ResetMode, SequenceVerb, StashVerb,
    split_remote_ref, validate_branch_name, validate_commit, validate_tag_name,
};

type Params = BTreeMap<String, String>;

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
            | ShortcutAction::GitSelectCommit
            | ShortcutAction::GitCheckoutCommit
            | ShortcutAction::GitCreateTag
            | ShortcutAction::GitDeleteTag
            | ShortcutAction::GitPushTag
            | ShortcutAction::GitCherryPick
            | ShortcutAction::GitRevert
            | ShortcutAction::GitReset
            | ShortcutAction::GitUndoCommit
            | ShortcutAction::GitMerge
            | ShortcutAction::GitRebase
            | ShortcutAction::GitRenameBranch
            | ShortcutAction::GitDeleteRemoteBranch
            | ShortcutAction::GitPullRebase
            | ShortcutAction::GitFetchAll
            | ShortcutAction::GitContinue
            | ShortcutAction::GitAbort
            | ShortcutAction::GitSkip
            | ShortcutAction::GitResolve
            | ShortcutAction::GitLogScope
            | ShortcutAction::GitSearch
            | ShortcutAction::GitShowGraph
            | ShortcutAction::GitShowChanges
    )
}

fn param<'a>(params: &'a Params, name: &str) -> Result<&'a str, String> {
    params
        .get(name)
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("missing `{name}`"))
}

fn index_param(params: &Params) -> usize {
    params
        .get("index")
        .and_then(|i| i.parse().ok())
        .unwrap_or(0)
}

fn reset_mode(raw: Option<&String>) -> Result<ResetMode, String> {
    match raw.map_or("mixed", String::as_str) {
        "soft" => Ok(ResetMode::Soft),
        "mixed" => Ok(ResetMode::Mixed),
        "hard" => Ok(ResetMode::Hard),
        other => Err(format!(
            "unknown reset mode `{other}`: use soft, mixed or hard"
        )),
    }
}

impl WellsAppView {
    pub(in crate::ui) fn run_git_view_action(
        &mut self,
        action: ShortcutAction,
        params: &Params,
        cx: &mut Context<Self>,
    ) -> Option<Result<(), String>> {
        if !is_git_view_action(action) {
            return None;
        }
        if !self.git_view_open() {
            self.open_git_view();
        }
        self.refresh_git_workbench(false, cx);
        let result = self.dispatch_git_view_action(action, params, cx);
        let id = crate::keymap::ActionRegistry::by_action(action).map_or("git", |s| s.id);
        Some(result.map_err(|err| format!("{id}: {err}")))
    }

    fn dispatch_git_view_action(
        &mut self,
        action: ShortcutAction,
        params: &Params,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let file = params.get("file").map(String::as_str);
        let op = match action {
            ShortcutAction::GitOpenView => return Ok(()),
            ShortcutAction::GitShowGraph => {
                self.set_git_mode(GitMode::Graph);
                return Ok(());
            }
            ShortcutAction::GitShowChanges => {
                self.set_git_mode(GitMode::Changes);
                return Ok(());
            }
            ShortcutAction::GitStage => {
                file.map_or(GitOp::StageAll, |f| GitOp::Stage(vec![f.into()]))
            }
            ShortcutAction::GitUnstage => {
                file.map_or(GitOp::UnstageAll, |f| GitOp::Unstage(vec![f.into()]))
            }
            ShortcutAction::GitDiscard => return self.ask_discard(file),
            ShortcutAction::GitCommit => return self.commit_action(params, cx),
            ShortcutAction::GitSwitchBranch => {
                self.switch_to_branch(param(params, "branch")?, cx);
                return Ok(());
            }
            ShortcutAction::GitCreateBranch => GitOp::CreateBranch {
                name: validate_branch_name(params.get("name").map_or("", String::as_str))?,
                start: params.get("start").cloned(),
            },
            ShortcutAction::GitDeleteBranch => {
                let name = param(params, "name")?.to_owned();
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
        params: &Params,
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
            ShortcutAction::GitStashDrop => return self.ask_drop_stash(index),
            ShortcutAction::GitFetch => GitOp::Fetch,
            ShortcutAction::GitPull => GitOp::Pull,
            ShortcutAction::GitPush => {
                self.prepare_push(cx);
                self.state.status_banner =
                    Some("Review the push in Wells and click Confirm to push".to_owned());
                return Ok(());
            }
            ShortcutAction::GitCreatePr => {
                self.prepare_pull_request(cx);
                self.state.status_banner =
                    Some("Review the pull request in Wells and click Create to send it".to_owned());
                return Ok(());
            }
            other => return self.dispatch_history_action(other, params, cx),
        };
        self.start_git_op(op, cx)
    }

    fn full_sha(&self, raw: &str) -> String {
        self.panels
            .workbench
            .log()
            .and_then(|log| {
                let row = log.row_of(raw)?;
                log.commit_at(row).map(|c| c.sha.clone())
            })
            .unwrap_or_else(|| raw.to_owned())
    }

    fn commit_param(&self, params: &Params) -> Result<(String, bool), String> {
        let sha = self.full_sha(param(params, "sha")?);
        let merge = self
            .panels
            .workbench
            .log()
            .and_then(|log| log.commits.iter().find(|c| c.sha == sha))
            .is_some_and(|c| c.parents.len() > 1);
        Ok((sha, merge))
    }

    fn dispatch_history_action(
        &mut self,
        action: ShortcutAction,
        params: &Params,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let op = match action {
            ShortcutAction::GitSelectCommit => {
                let sha = self.full_sha(param(params, "sha")?);
                return self.select_git_sha(&sha, cx);
            }
            ShortcutAction::GitCheckoutCommit => HistoryOp::CheckoutDetached {
                sha: self.commit_param(params)?.0,
            },
            ShortcutAction::GitCreateTag => HistoryOp::CreateTag {
                name: validate_tag_name(param(params, "name")?)?,
                sha: params
                    .get("sha")
                    .map_or("HEAD".to_owned(), |s| self.full_sha(s)),
            },
            ShortcutAction::GitDeleteTag => HistoryOp::DeleteTag {
                name: param(params, "name")?.to_owned(),
            },
            ShortcutAction::GitPushTag => HistoryOp::PushTag {
                remote: self.push_remote()?,
                name: param(params, "name")?.to_owned(),
            },
            ShortcutAction::GitCherryPick => {
                let (sha, merge) = self.commit_param(params)?;
                HistoryOp::CherryPick { sha, merge }
            }
            ShortcutAction::GitRevert => {
                let (sha, merge) = self.commit_param(params)?;
                HistoryOp::Revert { sha, merge }
            }
            ShortcutAction::GitReset => HistoryOp::Reset {
                mode: reset_mode(params.get("mode"))?,
                sha: self.commit_param(params)?.0,
            },
            other => return self.dispatch_branch_action(other, params, cx),
        };
        self.request_git_op(GitOp::History(op), cx);
        Ok(())
    }

    fn dispatch_branch_action(
        &mut self,
        action: ShortcutAction,
        params: &Params,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let op = match action {
            ShortcutAction::GitUndoCommit => {
                self.check_undo_allowed()?;
                HistoryOp::UndoCommit
            }
            ShortcutAction::GitMerge => HistoryOp::Merge {
                branch: param(params, "branch")?.to_owned(),
            },
            ShortcutAction::GitRebase => HistoryOp::Rebase {
                onto: param(params, "onto")?.to_owned(),
            },
            ShortcutAction::GitRenameBranch => HistoryOp::RenameBranch {
                old: param(params, "name")?.to_owned(),
                new: validate_branch_name(param(params, "new_name")?)?,
            },
            ShortcutAction::GitDeleteRemoteBranch => {
                let remotes = self.git_remotes();
                let full = param(params, "branch")?;
                let (remote, branch) = split_remote_ref(full, &remotes)
                    .ok_or_else(|| format!("`{full}` is not a remote branch"))?;
                HistoryOp::DeleteRemoteBranch {
                    remote: remote.to_owned(),
                    branch: branch.to_owned(),
                }
            }
            ShortcutAction::GitPullRebase => HistoryOp::PullRebase,
            ShortcutAction::GitFetchAll => HistoryOp::FetchAll,
            other => return self.dispatch_conflict_action(other, params, cx),
        };
        self.request_git_op(GitOp::History(op), cx);
        Ok(())
    }

    fn dispatch_conflict_action(
        &mut self,
        action: ShortcutAction,
        params: &Params,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let verb = match action {
            ShortcutAction::GitLogScope => {
                let scope = match param(params, "scope")? {
                    "all" => LogScope::All,
                    "current" => LogScope::Current,
                    other => return Err(format!("unknown scope `{other}`: use all or current")),
                };
                self.set_git_scope(scope, cx);
                return Ok(());
            }
            ShortcutAction::GitSearch => {
                let query = params.get("query").cloned().unwrap_or_default();
                return self.run_git_search(&query, cx);
            }
            ShortcutAction::GitResolve => return self.resolve_action(params, cx),
            ShortcutAction::GitContinue => SequenceVerb::Continue,
            ShortcutAction::GitAbort => SequenceVerb::Abort,
            _ => SequenceVerb::Skip,
        };
        let op = self.sequence_op(verb)?;
        self.request_git_op(op, cx);
        Ok(())
    }

    fn resolve_action(&mut self, params: &Params, cx: &mut Context<Self>) -> Result<(), String> {
        let path = param(params, "file")?.to_owned();
        let op = match params.get("side").map_or("resolved", String::as_str) {
            "resolved" => HistoryOp::MarkResolved(vec![path]),
            "ours" => HistoryOp::UseSide {
                path,
                theirs: false,
            },
            "theirs" => HistoryOp::UseSide { path, theirs: true },
            other => {
                return Err(format!(
                    "unknown side `{other}`: use resolved, ours or theirs"
                ));
            }
        };
        self.request_git_op(GitOp::History(op), cx);
        Ok(())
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
            .ok_or_else(|| format!("there is no stash@{{{index}}}"))?;
        self.ask_git_confirm(Pending::DropStash(entry));
        Ok(())
    }

    fn commit_action(&mut self, params: &Params, cx: &mut Context<Self>) -> Result<(), String> {
        let bench = &mut self.panels.workbench;
        if let Some(message) = params.get("message") {
            let (summary, body) = message.split_once('\n').unwrap_or((message, ""));
            bench.summary = summary.to_owned();
            bench.description = body.trim_start_matches('\n').to_owned();
        }
        bench.amend = params.get("amend").is_some_and(|a| a == "true");
        let request = CommitRequest {
            message: bench.message(),
            amend: bench.amend,
        };
        let has_staged = bench.status().is_none_or(|s| !s.staged.is_empty());
        validate_commit(&request, has_staged)?;
        self.start_git_op(GitOp::Commit(request), cx)
    }
}

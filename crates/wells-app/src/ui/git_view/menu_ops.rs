use gpui::{ClipboardItem, Context, Pixels, Point};

use super::super::WellsAppView;
use super::{GitField, OpenMenu, Prompt, PromptKind};
use crate::review::{
    GitOp, HistoryOp, MenuAction, MenuTarget, SequenceVerb, choose_push_remote, menu_op,
    validate_branch_name, validate_tag_name,
};

impl WellsAppView {
    pub(in crate::ui) fn git_remotes(&self) -> Vec<String> {
        self.panels
            .workbench
            .snapshot()
            .map(|s| s.remotes.clone())
            .unwrap_or_default()
    }

    pub(in crate::ui) fn push_remote(&self) -> Result<String, String> {
        let upstream = self
            .panels
            .workbench
            .status()
            .and_then(|s| s.branch.upstream_remote().map(str::to_owned));
        choose_push_remote(&self.git_remotes(), upstream.as_deref(), None)
    }

    pub(in crate::ui) fn check_undo_allowed(&self) -> Result<(), String> {
        let snapshot = self
            .panels
            .workbench
            .snapshot()
            .ok_or("The Git view is still loading; retry in a moment")?;
        if !snapshot.head_has_parent {
            return Err("There is no earlier commit to go back to".to_owned());
        }
        if snapshot.head_pushed {
            return Err("The last commit is already pushed; undo it with a revert".to_owned());
        }
        Ok(())
    }

    pub(in crate::ui) fn sequence_op(&self, verb: SequenceVerb) -> Result<GitOp, String> {
        let what = self
            .panels
            .workbench
            .snapshot()
            .and_then(|s| s.in_progress)
            .ok_or("No merge, rebase, cherry-pick or revert is in progress")?;
        if verb == SequenceVerb::Skip && !what.can_skip() {
            return Err(format!("{} cannot skip a commit", what.label()));
        }
        Ok(GitOp::History(HistoryOp::Sequence { what, verb }))
    }

    pub(in crate::ui) fn open_git_menu(&mut self, target: MenuTarget, at: Point<Pixels>) {
        let bench = &mut self.panels.workbench;
        bench.pull_menu = None;
        bench.focus = None;
        bench.menu = Some(OpenMenu { target, at });
    }

    pub(in crate::ui) fn run_git_menu_action(
        &mut self,
        action: MenuAction,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.panels.workbench.menu.take() else {
            return;
        };
        let remotes = self.git_remotes();
        let push_remote = self.push_remote().ok();
        if let Some(op) = menu_op(&menu.target, action, &remotes, push_remote.as_deref()) {
            self.request_git_op(op, cx);
            return;
        }
        if let Err(err) = self.run_git_menu_local(&menu.target, action, cx) {
            self.state.status_banner = Some(err);
        }
    }

    fn run_git_menu_local(
        &mut self,
        target: &MenuTarget,
        action: MenuAction,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match (target, action) {
            (MenuTarget::Commit { sha, .. }, MenuAction::CreateBranchHere) => {
                self.open_git_prompt(PromptKind::Branch {
                    start: Some(sha.clone()),
                });
            }
            (MenuTarget::Commit { sha, .. }, MenuAction::CreateTagHere) => {
                self.open_git_prompt(PromptKind::Tag { sha: sha.clone() });
            }
            (MenuTarget::Commit { sha, .. }, MenuAction::CopySha) => {
                cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()));
                self.state.status_banner = Some(format!("Copied {sha}"));
            }
            (MenuTarget::Commit { sha, .. }, MenuAction::CopyMessage) => {
                let message = self.commit_message(sha);
                cx.write_to_clipboard(ClipboardItem::new_string(message));
                self.state.status_banner = Some("Copied the commit message".to_owned());
            }
            (MenuTarget::Commit { .. }, MenuAction::OpenPr) => self.open_or_create_pr(cx),
            (MenuTarget::Stash { index }, MenuAction::StashShow) => {
                let entry = self.stash_entry(*index)?;
                self.open_git_stash(entry, cx);
            }
            (MenuTarget::Tag { .. }, MenuAction::PushTag) => {
                return Err(self.push_remote().err().unwrap_or_default());
            }
            (target, action) => self.run_branch_menu_local(target, action, cx)?,
        }
        Ok(())
    }

    fn run_branch_menu_local(
        &mut self,
        target: &MenuTarget,
        action: MenuAction,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let MenuTarget::Branch { name, .. } = target else {
            return Err("That entry does not apply here".to_owned());
        };
        match action {
            MenuAction::Checkout => self.switch_to_branch(name, cx),
            MenuAction::Rename => self.open_git_prompt(PromptKind::Rename { old: name.clone() }),
            MenuAction::Compare => self.open_git_compare(name.clone(), cx),
            MenuAction::PushBranch => {
                let upstream = self
                    .panels
                    .workbench
                    .snapshot()
                    .and_then(|s| s.branches.iter().find(|b| !b.remote && b.name == *name))
                    .and_then(|b| b.upstream.clone());
                self.prepare_branch_push(name.clone(), upstream, cx);
            }
            _ => return Err("That entry does not apply here".to_owned()),
        }
        Ok(())
    }

    fn stash_entry(&self, index: usize) -> Result<crate::review::StashEntry, String> {
        self.panels
            .workbench
            .snapshot()
            .and_then(|s| s.stashes.iter().find(|e| e.index == index).cloned())
            .ok_or_else(|| format!("stash@{{{index}}} no longer exists"))
    }

    fn commit_message(&self, sha: &str) -> String {
        if let Some(super::Detail::Commit {
            sha: shown,
            detail: Some(Ok(detail)),
        }) = &self.panels.workbench.detail
            && shown == sha
        {
            return detail.message.clone();
        }
        self.panels
            .workbench
            .log()
            .and_then(|log| log.commits.iter().find(|c| c.sha == sha))
            .map(|c| c.subject.clone())
            .unwrap_or_default()
    }

    pub(in crate::ui) fn open_or_create_pr(&mut self, cx: &mut Context<Self>) {
        let url = self
            .panels
            .workbench
            .forge
            .as_ref()
            .and_then(|(_, state)| state.as_ref())
            .and_then(|state| state.pull_request())
            .map(|pr| pr.url.clone());
        let Some(url) = url else {
            self.prepare_pull_request(cx);
            return;
        };
        let options = &self.panels.review.options;
        let opened = crate::review::plan_open_url(options, &url)
            .and_then(|plan| crate::review::launch(&plan, options));
        self.state.status_banner = Some(match opened {
            Ok(()) => format!("Opened {url}"),
            Err(err) => err,
        });
    }

    pub(in crate::ui) fn open_git_prompt(&mut self, kind: PromptKind) {
        let bench = &mut self.panels.workbench;
        bench.menu = None;
        bench.pull_menu = None;
        let value = match &kind {
            PromptKind::Rename { old } => old.clone(),
            _ => String::new(),
        };
        bench.prompt = Some(Prompt { kind, value });
        self.focus_git_field(GitField::Prompt);
    }

    pub(in crate::ui) fn submit_git_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.panels.workbench.prompt.clone() else {
            return;
        };
        let op = match &prompt.kind {
            PromptKind::Branch { start } => {
                validate_branch_name(&prompt.value).map(|name| GitOp::CreateBranch {
                    name,
                    start: start.clone(),
                })
            }
            PromptKind::Tag { sha } => validate_tag_name(&prompt.value).map(|name| {
                GitOp::History(HistoryOp::CreateTag {
                    name,
                    sha: sha.clone(),
                })
            }),
            PromptKind::Rename { old } => validate_branch_name(&prompt.value).map(|new| {
                GitOp::History(HistoryOp::RenameBranch {
                    old: old.clone(),
                    new,
                })
            }),
        };
        match op {
            Ok(op) => {
                self.close_git_prompt();
                self.request_git_op(op, cx);
            }
            Err(err) => self.state.status_banner = Some(err),
        }
    }

    pub(in crate::ui) fn close_git_prompt(&mut self) {
        let bench = &mut self.panels.workbench;
        bench.prompt = None;
        if bench.focus == Some(GitField::Prompt) {
            bench.focus = None;
        }
    }
}

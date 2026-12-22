use gpui::{Context, PathPromptOptions};

use super::super::WellsAppView;
use super::super::space_scope::display_folder;
use super::{FolderPick, GitMode};
use crate::review::{ChangeKind, PatchSource};

pub(in crate::ui) type PickFolder = fn(&mut WellsAppView, String, &mut Context<WellsAppView>);

const fn working_tree(source: &PatchSource) -> bool {
    matches!(
        source,
        PatchSource::Unstaged | PatchSource::Staged | PatchSource::Untracked
    )
}

impl WellsAppView {
    pub(in crate::ui) fn show_git_changes(
        &mut self,
        file: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.open_git_view();
        self.refresh_git_workbench(false, cx);
        self.set_git_mode(GitMode::Changes);
        let Some(file) = file else {
            return Ok(());
        };
        let source = self.working_source(file)?;
        self.open_git_diff(source, file.to_owned(), cx);
        Ok(())
    }

    fn working_source(&self, file: &str) -> Result<PatchSource, String> {
        let status = self
            .panels
            .workbench
            .status()
            .ok_or_else(|| "Git is still reading the status; try again".to_owned())?;
        let unstaged = status.unstaged.iter().find(|c| c.path == file);
        match unstaged.map(|c| c.kind) {
            Some(ChangeKind::Untracked) => Ok(PatchSource::Untracked),
            Some(_) => Ok(PatchSource::Unstaged),
            None if status.staged.iter().any(|c| c.path == file) => Ok(PatchSource::Staged),
            None => Err(format!("{file} is not among the listed changes")),
        }
    }

    pub(in crate::ui) fn set_git_mode(&mut self, mode: GitMode) {
        let bench = &mut self.panels.workbench;
        bench.mode = mode;
        bench.menu = None;
        bench.pull_menu = None;
        let foreign = bench
            .diff
            .as_ref()
            .is_some_and(|d| !working_tree(&d.source));
        if mode == GitMode::Changes && foreign {
            self.close_git_diff();
        }
    }

    pub(in crate::ui) fn git_diff_dropped(&self, source: &PatchSource, path: &str) -> bool {
        let bench = &self.panels.workbench;
        let Some(status) = bench.status() else {
            return false;
        };
        let list = match source {
            PatchSource::Staged => &status.staged,
            _ => &status.unstaged,
        };
        bench.mode == GitMode::Changes && !list.iter().any(|c| c.path == path)
    }

    pub(in crate::ui) fn use_git_folder(&mut self, dir: String, cx: &mut Context<Self>) {
        match self.git_view_base_target() {
            Ok(base) => {
                let base = base.dir;
                self.panels.workbench.folder = Some(FolderPick { base, dir });
                self.refresh_git_workbench(true, cx);
            }
            Err(err) => self.state.status_banner = Some(err),
        }
    }

    pub(in crate::ui) fn set_space_git_folder(&mut self, dir: String, cx: &mut Context<Self>) {
        let index = self.state.layout.active_space;
        let Some(space) = self.state.layout.spaces.get_mut(index) else {
            return;
        };
        if space.machine.is_some() {
            self.state.status_banner = Some("A remote Space's folder lives on that machine".into());
            return;
        }
        space.default_cwd = Some(dir.clone());
        self.save_layout();
        self.panels.workbench.folder = None;
        self.flash_git(&format!("Space folder set to {}", display_folder(&dir)));
        self.refresh_git_workbench(true, cx);
    }

    pub(in crate::ui) fn pick_git_folder(&mut self, apply: PickFolder, cx: &mut Context<Self>) {
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a git repository folder".into()),
        });
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(paths))) = chooser.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                match path.into_os_string().into_string() {
                    Ok(dir) => apply(view, dir, cx),
                    Err(_) => {
                        view.state.status_banner =
                            Some("The chosen folder path must be valid UTF-8".to_owned());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

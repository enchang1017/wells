use gpui::{Context, PathPromptOptions};

use super::super::WellsAppView;
use super::{FolderPick, GitMode};
use crate::review::PatchSource;

const fn working_tree(source: &PatchSource) -> bool {
    matches!(
        source,
        PatchSource::Unstaged | PatchSource::Staged | PatchSource::Untracked
    )
}

impl WellsAppView {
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
                self.panels.workbench.folder = Some(FolderPick { base, dir });
                self.refresh_git_workbench(true, cx);
            }
            Err(err) => self.state.status_banner = Some(err),
        }
    }

    pub(in crate::ui) fn choose_git_folder(&mut self, cx: &mut Context<Self>) {
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Show this folder's git repository".into()),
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
                    Ok(dir) => view.use_git_folder(dir, cx),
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

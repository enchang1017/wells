//! Git changes and work output panels (F49): background `git status` with a deadline and
//! a file cap, and a bounded, read-only tail of the selected session's output.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{Context, Div, MouseButton, div, prelude::*, px, rgb};

use super::team_workspace::button;
use super::{WellsAppView, with_hit_target};
use crate::backend::BackendCommand;
use crate::panels::{
    GitFile, GitLoadOptions, GitPanelState, OUTPUT_LINE_CHARS, OUTPUT_TAIL_LINES, OutputTail,
    OutputTarget, load_git_changes, resolve_output_target, tail_lines,
};
use crate::remote::SessionKey;

const GIT_REFRESH: Duration = Duration::from_secs(5);
const OUTPUT_REFRESH: Duration = Duration::from_millis(1000);

#[derive(Default)]
pub(super) struct GitView {
    pub(super) dir: Option<String>,
    pub(super) state: Option<GitPanelState>,
    pub(super) loading: bool,
    loaded_at: Option<Instant>,
    generation: u64,
    pub(super) options: GitLoadOptions,
}

#[derive(Default)]
pub(super) struct OutputView {
    pub(super) pinned: Option<SessionKey>,
    pub(super) target: Option<String>,
    pub(super) tail: Option<Result<OutputTail, String>>,
    in_flight: Option<u64>,
    next_request: u64,
    loaded_at: Option<Instant>,
    final_read: bool,
}

impl GitView {
    pub(super) fn force_reload(&mut self) {
        self.loaded_at = None;
    }
}

impl WellsAppView {
    fn git_target_dir(&self) -> Result<Option<String>, String> {
        let scope = self.state.layout.active_space().scope();
        match scope.alias() {
            Some(alias) => Err(alias.to_owned()),
            None => Ok(self.git_folder_target().ok().map(|target| target.dir)),
        }
    }

    pub(super) fn refresh_git_panel(&mut self, force: bool, cx: &mut Context<Self>) {
        let Ok(dir) = self.git_target_dir() else {
            return;
        };
        let git = &mut self.panels.git;
        let changed = git.dir != dir;
        let stale = git.loaded_at.is_none_or(|at| at.elapsed() >= GIT_REFRESH);
        if !(changed || force || stale) || (git.loading && !changed) {
            return;
        }
        git.dir.clone_from(&dir);
        git.generation += 1;
        let Some(dir) = dir else {
            git.state = Some(GitPanelState::NoFolder);
            git.loading = false;
            git.loaded_at = Some(Instant::now());
            return;
        };
        git.loading = true;
        let generation = git.generation;
        let options = git.options.clone();
        cx.spawn(async move |this, cx| {
            let state = cx
                .background_executor()
                .spawn(async move { load_git_changes(Path::new(&dir), &options) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_git_state(generation, state);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn apply_git_state(&mut self, generation: u64, state: GitPanelState) {
        let git = &mut self.panels.git;
        if generation != git.generation {
            return;
        }
        git.state = Some(state);
        git.loading = false;
        git.loaded_at = Some(Instant::now());
        self.sync_diff_with_git();
    }

    pub(super) fn pin_output(&mut self, key: Option<SessionKey>) {
        self.panels.output.pinned = key;
        self.panels.output.loaded_at = None;
        self.refresh_output_panel(true);
    }

    pub(super) fn refresh_output_panel(&mut self, force: bool) {
        let target = resolve_output_target(&self.state, self.panels.output.pinned.as_ref());
        let (id, exited) = match &target {
            OutputTarget::Local { id, exited, .. } => (id.clone(), *exited),
            _ => {
                self.panels.output.target = None;
                return;
            }
        };
        let output = &mut self.panels.output;
        let changed = output.target.as_deref() != Some(id.as_str());
        if changed {
            output.target = Some(id.clone());
            output.tail = None;
            output.final_read = false;
        }
        let stale = output
            .loaded_at
            .is_none_or(|at| at.elapsed() >= OUTPUT_REFRESH);
        let settled = exited && output.final_read;
        if output.in_flight.is_some() || settled || !(changed || force || stale) {
            return;
        }
        output.next_request += 1;
        output.in_flight = Some(output.next_request);
        output.final_read = exited;
        let request_id = output.next_request;
        self.backend.send(BackendCommand::ReadOutput {
            request_id,
            target: id,
            lines: OUTPUT_TAIL_LINES,
        });
    }

    pub(super) fn apply_output_loaded(
        &mut self,
        request_id: u64,
        target: &str,
        result: Result<String, String>,
    ) {
        let output = &mut self.panels.output;
        if output.in_flight == Some(request_id) {
            output.in_flight = None;
        }
        output.loaded_at = Some(Instant::now());
        if output.target.as_deref() != Some(target) {
            return;
        }
        if result.is_err() {
            output.final_read = false;
        }
        output.tail =
            Some(result.map(|content| tail_lines(&content, OUTPUT_TAIL_LINES, OUTPUT_LINE_CHARS)));
    }
}

fn note(chrome: &super::ThemePalette, selector: &str, text: String) -> Div {
    with_hit_target(
        div()
            .px_3()
            .py_2()
            .text_xs()
            .text_color(rgb(chrome.text_muted))
            .child(text),
        selector,
    )
}

fn git_message(state: Option<&GitPanelState>, loading: bool) -> Option<String> {
    let message = match state {
        None if loading => "Reading git status…".to_owned(),
        None => "Git status not loaded yet".to_owned(),
        Some(GitPanelState::NoFolder) => {
            "No folder: focus a session or give the Space a folder".to_owned()
        }
        Some(GitPanelState::Missing(dir)) => format!("{dir} does not exist"),
        Some(GitPanelState::NotRepo(dir)) => format!("{dir} is not a git repository"),
        Some(GitPanelState::TimedOut { dir, after }) => format!(
            "git status in {dir} took longer than {}s; showing nothing",
            after.as_secs()
        ),
        Some(GitPanelState::Failed(err)) => format!("git failed: {err}"),
        Some(GitPanelState::Changes { .. }) => return None,
    };
    Some(message)
}

impl WellsAppView {
    pub(super) fn render_git_body(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let body = div().flex().flex_col();
        if let Err(alias) = self.git_target_dir() {
            let text = format!("Git changes are shown for local Spaces only ({alias} is remote)");
            return body.child(note(&chrome, "git-empty", text));
        }
        let git = &self.panels.git;
        let body = if git.dir.is_some() {
            body.child(self.render_review_rows(cx))
        } else {
            body
        };
        if let Some(text) = git_message(git.state.as_ref(), git.loading) {
            return body.child(note(&chrome, "git-empty", text));
        }
        let Some(GitPanelState::Changes { changes, .. }) = &git.state else {
            return body;
        };
        let branch = changes.branch.clone().unwrap_or_else(|| "(unknown)".into());
        let summary = match changes.total {
            0 => format!("{branch} · working tree clean"),
            n => format!("{branch} · {n} changed"),
        };
        let mut body = body.child(note(&chrome, "git-summary", summary));
        for (index, file) in changes.files.iter().enumerate() {
            body = body.child(self.render_git_file(index, file, cx));
        }
        if changes.hidden() > 0 || !changes.complete {
            let more = if changes.complete {
                format!("+{} more", changes.hidden())
            } else {
                format!("+{} more (output capped)", changes.hidden())
            };
            body = body.child(note(&chrome, "git-more", more));
        }
        body.children(self.render_git_diff(cx))
    }

    fn render_git_file(
        &self,
        index: usize,
        file: &GitFile,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let chrome = self.workspace_chrome();
        let selector = format!("git-file-{index}");
        let selected = self.panels.review.diff.selected.as_ref() == Some(file);
        let pick = file.clone();
        let color = match file.code.trim() {
            "??" => chrome.text_muted,
            c if c.contains('D') => chrome.accent_red,
            c if c.contains('A') => chrome.accent_emerald,
            _ => chrome.accent_amber,
        };
        button(chrome, selector, file.path.clone())
            .gap_2()
            .when(selected, |row| row.bg(rgb(chrome.bg_active)))
            .child(
                div()
                    .flex_none()
                    .w(px(20.0))
                    .text_color(rgb(color))
                    .child(file.code.replace(' ', "·")),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.select_git_file(pick.clone(), cx);
                cx.notify();
            }))
    }

    pub(super) fn render_output_body(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let pinned = self.panels.output.pinned.is_some();
        let target = resolve_output_target(&self.state, self.panels.output.pinned.as_ref());
        let header = match &target {
            OutputTarget::None => None,
            OutputTarget::Local { label, exited, .. } => Some(if *exited {
                format!("{label} · exited")
            } else {
                label.clone()
            }),
            OutputTarget::Remote(key) => Some(key.qualified()),
            OutputTarget::Gone(id) => Some(id.chars().take(8).collect()),
        };
        let mut body = div().flex().flex_col();
        if let Some(header) = header {
            body = body.child(self.render_output_header(header, pinned, cx));
        }
        body.child(self.render_output_lines(&chrome, &target))
    }

    fn render_output_header(&self, label: String, pinned: bool, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_3()
            .pt_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(chrome.text_secondary))
                    .child(label),
            );
        if pinned {
            row = row.child(
                button(chrome, "output-follow", "Follow focus")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.pin_output(None);
                        cx.notify();
                    })),
            );
        }
        row
    }

    fn render_output_lines(&self, chrome: &super::ThemePalette, target: &OutputTarget) -> Div {
        let empty = |text: String| note(chrome, "output-empty", text);
        match target {
            OutputTarget::None => {
                return empty("Focus a pane with a session to follow its output".into());
            }
            OutputTarget::Remote(key) => {
                return empty(format!(
                    "Output of remote session {} shows in its pane",
                    key.qualified()
                ));
            }
            OutputTarget::Gone(id) => {
                return empty(format!("Session {id} is no longer available"));
            }
            OutputTarget::Local { .. } => {}
        }
        match &self.panels.output.tail {
            None => empty("Loading output…".into()),
            Some(Err(err)) => empty(format!("Output unavailable: {err}")),
            Some(Ok(tail)) if tail.lines.is_empty() => empty("No output yet".into()),
            Some(Ok(tail)) => {
                let mut lines = div().flex().flex_col().px_3().py_1().font_family("Menlo");
                if tail.truncated {
                    lines = lines.child(
                        div()
                            .text_xs()
                            .text_color(rgb(chrome.text_muted))
                            .child(format!("… showing the last {} lines", tail.lines.len())),
                    );
                }
                for line in &tail.lines {
                    lines = lines.child(div().text_xs().child(line.clone()));
                }
                with_hit_target(lines, "output-body")
            }
        }
    }
}

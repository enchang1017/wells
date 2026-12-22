use std::collections::BTreeMap;

use gpui::Stateful;
use wells_core::skills::workflow::{InputSpec, Inputs, WorkflowPlan};
use wells_protocol::TeamRole;

use super::super::*;
use super::workflow::{StartJob, WorkflowForm, missing_agents, parse_action_inputs};
use super::{LauncherField, launcher_button};

const ISSUE_WORKFLOW: &str = "wells-issue-to-pr";

impl WellsAppView {
    pub(in crate::ui) fn open_workflow_launcher(
        &mut self,
        name: Option<&str>,
        inputs: Inputs,
        folder: Option<String>,
    ) {
        self.open_launcher(None);
        if !self.launcher.open {
            return;
        }
        if let Some(folder) = folder {
            self.prefill_launcher_folder(folder);
        }
        self.launcher.workflow = Some(WorkflowForm::wanting(name, inputs));
        self.reload_launcher_workflows();
    }

    pub(in crate::ui) fn run_workflow_open_action(
        &mut self,
        params: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let name = params.get("name").map(String::as_str);
        self.open_workflow_launcher(name, parse_action_inputs(params), None);
        if self.launcher.open {
            Ok(())
        } else {
            Err(self
                .state
                .status_banner
                .clone()
                .unwrap_or_else(|| "The launcher is unavailable".to_owned()))
        }
    }

    pub(in crate::ui) fn start_issue_with_workflow(&mut self) -> Result<(), String> {
        let key = self
            .panels
            .issues
            .selected_issue()
            .map(|issue| issue.key.clone())
            .ok_or("Pick an issue first")?;
        let dir = self.issue_repo_dir()?;
        let inputs = Inputs::from([("issue".to_owned(), key)]);
        self.open_workflow_launcher(Some(ISSUE_WORKFLOW), inputs, Some(dir));
        if self.launcher.open {
            Ok(())
        } else {
            Err("The launcher is unavailable".to_owned())
        }
    }

    pub(super) fn set_launcher_workflow_mode(&mut self, on: bool) {
        if self.launcher.pending_pane.is_some() || self.launcher.adopt_session_id.is_some() {
            return;
        }
        self.launcher.error = None;
        if !on {
            self.launcher.workflow = None;
            return;
        }
        if self.launcher.workflow.is_none() {
            self.launcher.workflow = Some(WorkflowForm::default());
            self.reload_launcher_workflows();
        }
    }

    pub(super) fn reload_launcher_workflows(&mut self) {
        let folder = self
            .launcher
            .inspected
            .as_ref()
            .map(|f| f.cwd.clone())
            .unwrap_or_else(|| self.launcher.folder.trim().to_owned());
        let env = self.skills.env.clone();
        let Some(form) = self.launcher.workflow.as_mut() else {
            return;
        };
        if folder.is_empty() || !std::path::Path::new(&folder).is_dir() {
            form.repo = None;
            form.preview = None;
            return;
        }
        form.load(env.as_ref(), std::path::Path::new(&folder));
        form.refresh_preview(env.as_ref(), &self.state.registry);
        if form.focus.is_some() {
            self.launcher.focus(LauncherField::Name);
        }
    }

    fn refresh_launcher_workflow_preview(&mut self) {
        let env = self.skills.env.clone();
        if let Some(form) = self.launcher.workflow.as_mut() {
            form.refresh_preview(env.as_ref(), &self.state.registry);
        }
        self.launcher.error = None;
    }

    fn select_launcher_workflow(&mut self, index: usize) {
        if let Some(form) = self.launcher.workflow.as_mut() {
            form.select(index);
        }
        self.refresh_launcher_workflow_preview();
    }

    fn set_workflow_value(&mut self, name: &str, value: String) {
        if let Some(form) = self.launcher.workflow.as_mut() {
            form.values.insert(name.to_owned(), value);
        }
        self.refresh_launcher_workflow_preview();
    }

    pub(super) fn handle_workflow_key(
        &mut self,
        key: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = self.launcher.workflow.as_mut() else {
            return false;
        };
        if form.starting {
            return true;
        }
        match key.key.as_str() {
            "enter" | "return" => {
                self.submit_workflow(cx);
                return true;
            }
            "tab" => {
                form.cycle_focus(key.modifiers.shift);
                return true;
            }
            _ => {}
        }
        let Some(name) = form.focus.clone() else {
            return false;
        };
        let mut value = form.values.get(&name).cloned().unwrap_or_default();
        if key.key == "backspace" {
            value.pop();
        } else if key.modifiers.control || key.modifiers.platform {
            return false;
        } else if let Some(ch) = key
            .key_char
            .as_deref()
            .or((key.key == "space").then_some(" "))
            .filter(|ch| !ch.is_empty() && !ch.chars().any(char::is_control))
        {
            value.push_str(ch);
        } else {
            return key.key != "escape";
        }
        self.set_workflow_value(&name, value);
        true
    }

    pub(super) fn paste_workflow_text(&mut self, text: &str) -> bool {
        let Some(name) = self
            .launcher
            .workflow
            .as_ref()
            .and_then(|f| f.focus.clone())
        else {
            return false;
        };
        let mut value = self
            .launcher
            .workflow
            .as_ref()
            .and_then(|f| f.values.get(&name).cloned())
            .unwrap_or_default();
        value.push_str(text);
        self.set_workflow_value(&name, value);
        true
    }

    pub(super) fn workflow_start_blocker(&self) -> Option<String> {
        let form = self.launcher.workflow.as_ref()?;
        if form.starting || self.launcher.pending_pane.is_some() {
            return Some("Starting…".to_owned());
        }
        let entry = match form.entry() {
            Some(entry) => entry,
            None => return Some("Choose a workflow.".to_owned()),
        };
        if let Some(problem) = &entry.problem {
            return Some(problem.clone());
        }
        if !entry.runnable() {
            return Some(format!(
                "Trust {} in Settings › Skills before running it.",
                entry.source.name
            ));
        }
        let missing = form.missing_required();
        if !missing.is_empty() {
            return Some(format!("Fill in {}.", missing.join(", ")));
        }
        match &form.preview {
            Some(Ok(plan)) => {
                let absent = missing_agents(plan, self.launcher.installed_agents.as_ref());
                (!absent.is_empty()).then(|| {
                    let names: Vec<&str> = absent.iter().map(|k| k.as_str()).collect();
                    format!("Install {} or pick another agent.", names.join(", "))
                })
            }
            Some(Err(err)) => Some(err.clone()),
            None => Some("Choose a working folder.".to_owned()),
        }
    }

    pub(super) fn submit_workflow(&mut self, cx: &mut Context<Self>) {
        if let Some(blocker) = self.workflow_start_blocker() {
            self.launcher.error = Some(blocker);
            return;
        }
        if !self.state.daemon_connected {
            self.launcher.error = Some("Waiting for the Wells daemon to connect.".into());
            return;
        }
        let Some(job) = self.workflow_start_job() else {
            return;
        };
        if let Some(form) = self.launcher.workflow.as_mut() {
            form.starting = true;
        }
        self.launcher.error = None;
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { job.prepare() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.finish_workflow_start(prepared);
                cx.notify();
            });
        })
        .detach();
    }

    fn workflow_start_job(&mut self) -> Option<StartJob> {
        let form = self.launcher.workflow.as_ref()?;
        let result = form.def().and_then(|def| {
            Ok(StartJob {
                def,
                values: form.values.clone(),
                repo: form.repo.clone().ok_or("Choose a working folder.")?,
                env: self.skills.env.clone().ok_or("Skills are unavailable.")?,
                registry: self.state.registry.clone(),
                jira: self.panels.issues.env.clone(),
                options: self.panels.review.options.clone(),
            })
        });
        match result {
            Ok(job) => Some(job),
            Err(err) => {
                self.launcher.error = Some(err);
                None
            }
        }
    }

    fn finish_workflow_start(&mut self, prepared: Result<crate::backend::FolderLaunch, String>) {
        if let Some(form) = self.launcher.workflow.as_mut() {
            form.starting = false;
        }
        match prepared {
            Ok(request) => {
                self.launcher.last_workflow_launch = Some(request.clone());
                self.launch_folder_in_new_tab(request);
            }
            Err(err) => self.launcher.error = Some(err),
        }
    }

    pub(super) fn render_workflow_start_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let blocker = self.workflow_start_blocker();
        let starting = self.launcher.workflow.as_ref().is_some_and(|f| f.starting)
            || self.launcher.pending_pane.is_some();
        launcher_button(chrome, "launcher-workflow-start", blocker.is_none())
            .when(blocker.is_some(), |b| b.opacity(0.5).cursor_default())
            .child(if starting { "Starting…" } else { "Start" })
            .on_click(cx.listener(|view, _, _, cx| {
                view.submit_workflow(cx);
                cx.notify();
            }))
    }

    pub(super) fn render_launcher_mode_toggle(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let workflow = self.launcher.workflow.is_some();
        div()
            .flex()
            .gap_2()
            .child(
                launcher_button(chrome, "launcher-mode-agent", !workflow)
                    .child("Agent")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.set_launcher_workflow_mode(false);
                        cx.notify();
                    })),
            )
            .child(
                launcher_button(chrome, "launcher-mode-workflow", workflow)
                    .child("Workflow")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.set_launcher_workflow_mode(true);
                        cx.notify();
                    })),
            )
    }

    pub(super) fn render_launcher_workflow(&self, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let Some(form) = self.launcher.workflow.as_ref() else {
            return div();
        };
        let mut col = div().flex().flex_col().gap_3();
        if let Some(err) = &form.load_error {
            return col.child(muted(chrome.text_muted, err.clone()));
        }
        if form.repo.is_none() {
            return col.child(muted(chrome.text_muted, "Choose a working folder."));
        }
        col = col.child(self.render_workflow_list(form, cx));
        if let Some(spec) = form.entry().and_then(|e| e.spec.as_ref()) {
            for input in &spec.inputs {
                col = col.child(self.render_workflow_input(form, input, cx));
            }
        }
        col.child(self.render_workflow_preview(form))
    }

    fn render_workflow_list(&self, form: &WorkflowForm, cx: &mut Context<Self>) -> Div {
        let chrome = self.workspace_chrome();
        let rows = form.entries.iter().enumerate().map(|(i, entry)| {
            let title = entry
                .spec
                .as_ref()
                .map_or_else(|| entry.source.name.clone(), |s| s.title.clone());
            let mut label = format!(
                "{title} · {} · {}",
                entry.source.name,
                entry.source.scope.label()
            );
            if entry.problem.is_some() {
                label.push_str(" · invalid");
            } else if !entry.runnable() {
                label.push_str(" · untrusted");
            }
            launcher_button(
                chrome,
                ElementId::Name(format!("launcher-workflow-{i}").into()),
                form.selected == Some(i),
            )
            .when(!entry.runnable(), |b| b.opacity(0.5))
            .child(label)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.select_launcher_workflow(i);
                cx.notify();
            }))
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted(chrome.text_secondary, "Workflow"))
            .child(
                div()
                    .id("launcher-workflow-list")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows),
            )
    }

    fn render_workflow_input(
        &self,
        form: &WorkflowForm,
        input: &InputSpec,
        cx: &mut Context<Self>,
    ) -> Div {
        let chrome = self.workspace_chrome();
        let title = if input.required {
            format!("{} *", input.name)
        } else {
            input.name.clone()
        };
        let value = form.values.get(&input.name).cloned().unwrap_or_default();
        let field = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted(chrome.text_secondary, title));
        if input.choices.is_empty() {
            field.child(self.render_workflow_text(form, input, value, cx))
        } else {
            field.child(self.render_workflow_choices(input, &value, cx))
        }
    }

    fn render_workflow_choices(
        &self,
        input: &InputSpec,
        value: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let chips = input.choices.iter().map(|choice| {
            let name = input.name.clone();
            let picked = choice.clone();
            launcher_button(
                chrome,
                ElementId::Name(format!("launcher-workflow-input-{}-{choice}", input.name).into()),
                value == choice,
            )
            .child(choice.clone())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.set_workflow_value(&name, picked.clone());
                cx.notify();
            }))
        });
        div()
            .id(ElementId::Name(
                format!("launcher-workflow-input-{}", input.name).into(),
            ))
            .flex()
            .flex_wrap()
            .gap_2()
            .children(chips)
    }

    fn render_workflow_text(
        &self,
        form: &WorkflowForm,
        input: &InputSpec,
        value: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let focused = form.focus.as_deref() == Some(input.name.as_str());
        let placeholder = input.description.clone().unwrap_or_default();
        let empty = value.is_empty();
        let display = match (empty, focused) {
            (true, true) => format!("▏ {placeholder}"),
            (true, false) => placeholder,
            (false, true) => format!("{value}▏"),
            (false, false) => value,
        };
        let name = input.name.clone();
        launcher_button(
            chrome,
            ElementId::Name(format!("launcher-workflow-input-{}", input.name).into()),
            focused,
        )
        .h(px(33.))
        .cursor_text()
        .text_color(rgb(if empty {
            chrome.text_muted
        } else {
            chrome.text_primary
        }))
        .overflow_hidden()
        .whitespace_nowrap()
        .child(display)
        .on_click(cx.listener(move |view, _, window, cx| {
            view.focus_handle.focus(window, cx);
            view.launcher.focus(LauncherField::Name);
            if let Some(form) = view.launcher.workflow.as_mut() {
                form.focus = Some(name.clone());
            }
            cx.notify();
        }))
    }

    fn render_workflow_preview(&self, form: &WorkflowForm) -> Stateful<Div> {
        let chrome = self.workspace_chrome();
        let body = match &form.preview {
            Some(Ok(plan)) => preview_lines(plan, self.launcher.installed_agents.as_ref()),
            Some(Err(err)) => vec![(err.clone(), true)],
            None => Vec::new(),
        };
        div()
            .id("launcher-workflow-preview")
            .debug_selector(|| "launcher-workflow-preview".to_owned())
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(chrome.border))
            .text_xs()
            .children(body.into_iter().map(move |(line, dim)| {
                div()
                    .text_color(rgb(if dim {
                        chrome.text_muted
                    } else {
                        chrome.text_primary
                    }))
                    .child(line)
            }))
    }
}

fn muted(color: u32, text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(rgb(color)).child(text.into())
}

pub(in crate::ui) fn preview_lines(
    plan: &WorkflowPlan,
    installed: Option<&std::collections::HashSet<wells_protocol::AgentKind>>,
) -> Vec<(String, bool)> {
    let mut lines = vec![(format!("Team {}", plan.team), false)];
    match &plan.team_worktree {
        Some(tree) => lines.push((
            format!("Worktree {} (branch {})", tree.path.display(), tree.branch),
            false,
        )),
        None => lines.push((format!("Folder {}", plan.repo.display()), false)),
    }
    let absent = missing_agents(plan, installed);
    for member in plan.members() {
        let role = if member.role == TeamRole::Lead {
            "Lead"
        } else {
            "Worker"
        };
        let mut line = format!("{role} {} · {}", member.label(), member.agent.as_str());
        if member.own_worktree {
            line.push_str(" · own worktree");
        }
        let missing = absent.contains(&member.agent);
        if missing {
            line.push_str(&format!(" · {} is not installed", member.agent.as_str()));
        }
        lines.push((line, missing));
    }
    lines
}

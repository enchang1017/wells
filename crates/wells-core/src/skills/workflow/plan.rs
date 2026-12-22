use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use wells_protocol::{AgentKind, TeamRole};

use super::def::{WorkflowDef, WorkflowError};
use super::inputs::{Inputs, resolve_inputs, substitute, with_slug};
use super::message::{lead_message, worker_message};
use super::spec::WorktreeMode;
use crate::AgentRegistry;
use crate::issues::WORKTREES_DIR;
use crate::skills::Scope;
use crate::team::{TeamRecipe, TeamRecipeMember};
use crate::templates::{
    AgentTemplate, DEFAULT_TEMPLATE_READY_TIMEOUT_MS, FirstMessageMode, LABEL_TEMPLATE,
    TemplateScope, load_template, parse_markdown_template,
};

pub const LABEL_WORKFLOW: &str = "wells.workflow";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueContext {
    pub branch: String,
    pub text: String,
}

pub struct PlanContext<'a> {
    pub repo: &'a Path,
    pub personal_templates: Option<&'a Path>,
    pub registry: &'a AgentRegistry,
    pub folder: PathBuf,
    pub issue: Option<IssueContext>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TeamWorktree {
    pub folder: String,
    pub branch: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedMember {
    pub role: TeamRole,
    pub name: Option<String>,
    pub agent: AgentKind,
    pub template: Option<String>,
    pub base_command: Vec<String>,
    pub first_message: Option<String>,
    pub mode: FirstMessageMode,
    pub ready_timeout_ms: u64,
    pub ready_pattern: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub task: Option<String>,
    pub cwd: Option<String>,
    pub own_worktree: bool,
}

impl PlannedMember {
    pub fn command(&self) -> Vec<String> {
        let mut command = self.base_command.clone();
        if self.mode == FirstMessageMode::Arg
            && let Some(message) = &self.first_message
        {
            command.push(message.clone());
        }
        command
    }

    pub fn label(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| self.agent.as_str().to_owned())
    }

    pub fn program(&self) -> &str {
        self.base_command.first().map_or("", String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkflowPlan {
    pub workflow: String,
    pub scope: Scope,
    pub title: String,
    pub folder: PathBuf,
    pub team: String,
    pub notes: Option<String>,
    pub repo: PathBuf,
    pub worktree: WorktreeMode,
    pub team_worktree: Option<TeamWorktree>,
    pub inputs: Inputs,
    pub lead: Option<PlannedMember>,
    pub workers: Vec<PlannedMember>,
}

impl WorkflowPlan {
    pub fn members(&self) -> impl Iterator<Item = &PlannedMember> {
        self.lead.iter().chain(self.workers.iter())
    }

    pub fn shared_cwd(&self) -> PathBuf {
        self.team_worktree
            .as_ref()
            .map_or_else(|| self.repo.clone(), |tree| tree.path.clone())
    }

    pub fn member_cwd(&self, member: &PlannedMember) -> PathBuf {
        match &member.cwd {
            Some(cwd) if Path::new(cwd).is_absolute() => PathBuf::from(cwd),
            Some(cwd) => self.repo.join(cwd),
            None => self.shared_cwd(),
        }
    }

    pub fn missing_programs(&self, search_path: &str) -> Vec<String> {
        let mut missing: Vec<String> = self
            .members()
            .map(PlannedMember::program)
            .filter(|program| find_program(search_path, program).is_none())
            .map(str::to_owned)
            .collect();
        missing.dedup();
        missing
    }
}

pub fn find_program(search_path: &str, program: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |path: &Path| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.is_empty() {
        return None;
    }
    if program.contains('/') {
        let path = PathBuf::from(program);
        return executable(&path).then_some(path);
    }
    search_path
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| executable(candidate))
}

pub fn build_plan(
    def: &WorkflowDef,
    provided: &Inputs,
    ctx: &PlanContext<'_>,
) -> Result<WorkflowPlan, WorkflowError> {
    let inputs = resolve_inputs(&def.spec, provided).map_err(WorkflowError::Usage)?;
    let recipe = substitute_recipe(def, &inputs)?;
    let team_worktree = team_worktree(def, &recipe.name, ctx);
    let mode = def.spec.worktree;
    let plan_one = |member: &TeamRecipeMember, role: TeamRole| {
        plan_member(def, member, role, mode, ctx).map_err(|err| {
            WorkflowError::Invalid(format!(
                "workflow `{}`, member `{}`: {err}",
                def.source.name,
                member.name.as_deref().unwrap_or(member.agent.as_str())
            ))
        })
    };
    let lead = recipe
        .lead
        .as_ref()
        .map(|m| plan_one(m, m.role.unwrap_or(TeamRole::Lead)))
        .transpose()?;
    let workers = recipe
        .workers
        .iter()
        .map(|m| plan_one(m, m.role.unwrap_or(TeamRole::Worker)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut plan = WorkflowPlan {
        workflow: def.source.name.clone(),
        scope: def.source.scope,
        title: def.spec.title.clone(),
        folder: ctx.folder.clone(),
        team: recipe.name.clone(),
        notes: recipe.notes.clone(),
        repo: ctx.repo.to_path_buf(),
        worktree: mode,
        team_worktree,
        inputs,
        lead,
        workers,
    };
    finish_messages(def, &mut plan, ctx);
    Ok(plan)
}

fn substitute_recipe(def: &WorkflowDef, inputs: &Inputs) -> Result<TeamRecipe, WorkflowError> {
    let invalid = |msg: String| {
        WorkflowError::Invalid(format!(
            "workflow `{}`, {}: {msg}",
            def.source.name, def.spec.recipe
        ))
    };
    let vars = with_slug(&def.spec, inputs);
    let value = substitute(&def.recipe, &vars).map_err(invalid)?;
    let recipe: TeamRecipe =
        serde_json::from_value(value).map_err(|err| invalid(err.to_string()))?;
    recipe.validate().map_err(|err| invalid(err.to_string()))?;
    Ok(recipe)
}

fn team_worktree(def: &WorkflowDef, team: &str, ctx: &PlanContext<'_>) -> Option<TeamWorktree> {
    if def.spec.worktree != WorktreeMode::Team {
        return None;
    }
    let (folder, branch) = match &ctx.issue {
        Some(issue) => (issue.branch.clone(), issue.branch.clone()),
        None => {
            let slug = crate::team::slugify_team_component(team, "team");
            (format!("wells-{slug}"), format!("wells/{slug}/team"))
        }
    };
    Some(TeamWorktree {
        path: ctx.repo.join(WORKTREES_DIR).join(&folder),
        folder,
        branch,
    })
}

fn plan_member(
    def: &WorkflowDef,
    member: &TeamRecipeMember,
    role: TeamRole,
    mode: WorktreeMode,
    ctx: &PlanContext<'_>,
) -> Result<PlannedMember, String> {
    let template = member
        .template
        .as_deref()
        .map(|name| resolve_template(def, name, ctx))
        .transpose()?;
    let mut planned = member_from_template(member, role, template.as_ref(), ctx.registry);
    planned
        .labels
        .insert(LABEL_WORKFLOW.to_owned(), def.source.name.clone());
    planned.own_worktree =
        member.cwd.is_none() && (member.worktree || mode == WorktreeMode::Member);
    Ok(planned)
}

pub fn plan_recipe_member(
    member: &TeamRecipeMember,
    role: TeamRole,
    cwd: &Path,
    personal_templates: Option<&Path>,
    registry: &AgentRegistry,
) -> Result<PlannedMember, String> {
    let template = member
        .template
        .as_deref()
        .map(|name| load_named_template(name, cwd, personal_templates))
        .transpose()?;
    let mut planned = member_from_template(member, role, template.as_ref(), registry);
    if let Some(body) = planned.first_message.take() {
        planned.first_message = worker_message(&body, planned.task.as_deref());
    }
    Ok(planned)
}

fn member_from_template(
    member: &TeamRecipeMember,
    role: TeamRole,
    template: Option<&AgentTemplate>,
    registry: &AgentRegistry,
) -> PlannedMember {
    let mut labels = template.map(|t| t.labels.clone()).unwrap_or_default();
    if let Some(t) = template {
        labels.insert(LABEL_TEMPLATE.to_owned(), t.name.clone());
    }
    PlannedMember {
        role,
        name: member.name.clone(),
        agent: member.agent.clone(),
        template: member.template.clone(),
        base_command: base_command(member, template, registry),
        first_message: template.map(|t| t.body.clone()),
        mode: template.map_or(FirstMessageMode::Arg, |t| t.first_message_mode),
        ready_timeout_ms: template.map_or(DEFAULT_TEMPLATE_READY_TIMEOUT_MS, |t| {
            t.effective_ready_timeout_ms()
        }),
        ready_pattern: template.and_then(|t| t.ready_pattern.clone()),
        labels,
        task: member.task.clone().filter(|t| !t.trim().is_empty()),
        cwd: member.cwd.clone(),
        own_worktree: member.worktree && member.cwd.is_none(),
    }
}

fn base_command(
    member: &TeamRecipeMember,
    template: Option<&AgentTemplate>,
    registry: &AgentRegistry,
) -> Vec<String> {
    if let Some(command) = member.command.clone().filter(|c| !c.is_empty()) {
        return command;
    }
    let mut command = template
        .and_then(|t| t.command.clone())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| {
            vec![registry.get(&member.agent).map_or_else(
                || member.agent.as_str().to_owned(),
                |a| a.cli_binary.clone(),
            )]
        });
    if let Some(t) = template {
        command.extend(t.args.iter().cloned());
    }
    command
}

pub fn resolve_template(
    def: &WorkflowDef,
    name: &str,
    ctx: &PlanContext<'_>,
) -> Result<AgentTemplate, String> {
    if let Some(text) = def.template_text(name) {
        let path = ctx.folder.join("templates").join(format!("{name}.md"));
        return parse_markdown_template(&text, name, TemplateScope::Project, path)
            .map_err(|err| err.to_string());
    }
    load_named_template(name, ctx.repo, ctx.personal_templates)
}

fn load_named_template(
    name: &str,
    cwd: &Path,
    personal: Option<&Path>,
) -> Result<AgentTemplate, String> {
    match load_template(name, cwd, personal) {
        Ok(template) => Ok(template),
        Err(crate::CoreError::TemplateNotFound { .. }) => Err(format!(
            "template `{name}` is not in the workflow's templates/, .wells/templates or your personal templates"
        )),
        Err(err) => Err(err.to_string()),
    }
}

fn finish_messages(def: &WorkflowDef, plan: &mut WorkflowPlan, ctx: &PlanContext<'_>) {
    let snapshot = plan.clone();
    if let Some(lead) = plan.lead.as_mut() {
        let body = lead.first_message.take().unwrap_or_default();
        lead.first_message = Some(lead_message(def, &snapshot, &body, ctx.issue.as_ref()));
    }
    for worker in &mut plan.workers {
        let body = worker.first_message.take().unwrap_or_default();
        worker.first_message = worker_message(&body, worker.task.as_deref());
    }
}

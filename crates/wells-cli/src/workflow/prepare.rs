use wells_core::AgentRegistry;
use wells_core::default_personal_templates_dir;
use wells_core::issues::{GitRun, SystemGit};
use wells_core::jira::{JiraEnv, JiraSession, branch_name, first_message};
use wells_core::skills::workflow::{
    Inputs, IssueContext, PlanContext, Requirement, WorkflowDef, WorkflowError, WorkflowPlan,
    build_plan, find_workflow, materialize_folder, parse_input_args, resolve_inputs,
    workflow_folder,
};

use super::Request;
use crate::skill::context::Ctx;

pub struct Prepared {
    pub plan: WorkflowPlan,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Preview,
    Launch,
}

pub fn provided_inputs(req: &Request) -> Result<Inputs, WorkflowError> {
    let mut inputs = parse_input_args(&req.input).map_err(WorkflowError::Usage)?;
    if let Some(task) = &req.task {
        if inputs.contains_key("task") {
            return Err(WorkflowError::Usage(
                "give the task once: --task or --input task=…".to_owned(),
            ));
        }
        inputs.insert("task".to_owned(), task.clone());
    }
    Ok(inputs)
}

pub fn prepare(req: &Request, mode: Mode) -> Result<Prepared, WorkflowError> {
    let ctx = Ctx::resolve(req.cwd.as_deref()).map_err(WorkflowError::Usage)?;
    let loaded = ctx.load().map_err(WorkflowError::Failed)?;
    let def = find_workflow(&loaded.catalog, &loaded.trust, &req.name)?;
    let provided = provided_inputs(req)?;
    let repo = ctx
        .project_root
        .clone()
        .ok_or_else(|| WorkflowError::Failed("cannot resolve the project folder".to_owned()))?;
    if def.spec.requires(Requirement::Git) {
        SystemGit::default()
            .git(&repo, &["rev-parse", "--show-toplevel"])
            .map_err(|_| {
                WorkflowError::Failed(format!(
                    "workflow `{}` needs a git repository; {} is not one",
                    req.name,
                    repo.display()
                ))
            })?;
    }
    let mut warnings = Vec::new();
    let issue = if def.spec.requires(Requirement::Jira) {
        Some(issue_context(&def, &provided, mode, &mut warnings)?)
    } else {
        None
    };
    let folder = match mode {
        Mode::Launch => {
            materialize_folder(&def.source, &ctx.env.state_dir).map_err(WorkflowError::Failed)?
        }
        Mode::Preview => workflow_folder(&def.source, &ctx.env.state_dir),
    };
    let personal = default_personal_templates_dir();
    let registry = AgentRegistry::load_default();
    let plan = build_plan(
        &def,
        &provided,
        &PlanContext {
            repo: &repo,
            personal_templates: personal.as_deref(),
            registry: &registry,
            folder,
            issue,
        },
    )?;
    Ok(Prepared { plan, warnings })
}

fn issue_key(def: &WorkflowDef, provided: &Inputs) -> Result<String, WorkflowError> {
    let inputs = resolve_inputs(&def.spec, provided).map_err(WorkflowError::Usage)?;
    inputs
        .get("issue")
        .filter(|key| !key.is_empty())
        .cloned()
        .ok_or_else(|| {
            WorkflowError::Invalid(format!(
                "workflow `{}` requires jira but has no `issue` input",
                def.source.name
            ))
        })
}

fn issue_context(
    def: &WorkflowDef,
    provided: &Inputs,
    mode: Mode,
    warnings: &mut Vec<String>,
) -> Result<IssueContext, WorkflowError> {
    let key = issue_key(def, provided)?;
    let fetched = JiraSession::connect(&JiraEnv::default()).and_then(|session| {
        let issue = session.issue(&key)?;
        let url = session.browse_url(&issue.key);
        Ok((issue, url))
    });
    match fetched {
        Ok((issue, url)) => Ok(IssueContext {
            branch: branch_name(&issue.key, &issue.summary),
            text: first_message(&issue, url.as_deref()),
        }),
        Err(err) if mode == Mode::Preview => {
            warnings.push(format!(
                "could not read {key} from Jira ({}); the preview uses the key only",
                err.summary()
            ));
            Ok(IssueContext {
                branch: key.clone(),
                text: format!("Work on Jira issue {key}"),
            })
        }
        Err(err) => Err(WorkflowError::Failed(format!(
            "cannot read {key} from Jira: {} (check `wells jira status`)",
            err.summary()
        ))),
    }
}

pub fn search_path() -> String {
    std::env::var("PATH").unwrap_or_default()
}

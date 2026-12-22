use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use wells_core::default_personal_templates_dir;
use wells_core::issues::{GitRun, ensure_named_worktree};
use wells_core::jira::{JiraEnv, JiraSession, branch_name, first_message};
use wells_core::skills::workflow::{
    Inputs, IssueContext, PlanContext, Requirement, WorkflowDef, WorkflowEntry, WorkflowPlan,
    build_plan, find_workflow, list_workflows, materialize_folder, workflow_folder,
};
use wells_core::skills::{Catalog, SkillsEnv, TrustStore, resolve_project_root, scan_catalog};
use wells_core::{AgentRegistry, create_git_worktree};
use wells_protocol::AgentKind;

use crate::backend::FolderLaunch;
use crate::review::ReviewOptions;
use crate::workflow_launch::{MemberPlace, folder_launch};

#[derive(Default)]
pub(in crate::ui) struct WorkflowForm {
    pub(super) entries: Vec<WorkflowEntry>,
    catalog: Option<Catalog>,
    trust: TrustStore,
    pub(super) repo: Option<PathBuf>,
    pub(super) selected: Option<usize>,
    pub(in crate::ui) values: Inputs,
    pub(super) focus: Option<String>,
    pub(super) preview: Option<Result<WorkflowPlan, String>>,
    pub(super) starting: bool,
    pub(super) wanted: Option<String>,
    pub(super) load_error: Option<String>,
}

impl WorkflowForm {
    pub(super) fn wanting(name: Option<&str>, values: Inputs) -> Self {
        Self {
            wanted: name.map(str::to_owned),
            values,
            ..Self::default()
        }
    }

    pub(in crate::ui) fn entry(&self) -> Option<&WorkflowEntry> {
        self.selected.and_then(|i| self.entries.get(i))
    }

    pub(super) fn load(&mut self, env: Option<&SkillsEnv>, folder: &Path) {
        let Some(env) = env else {
            self.load_error = Some("Skills are unavailable in this window.".to_owned());
            return;
        };
        let repo = resolve_project_root(folder);
        let catalog = scan_catalog(env, Some(&repo));
        self.trust = TrustStore::load(&env.trust_path()).unwrap_or_default();
        self.entries = list_workflows(&catalog, &self.trust);
        self.catalog = Some(catalog);
        self.repo = Some(repo);
        self.load_error = None;
        let wanted = self
            .wanted
            .clone()
            .or_else(|| self.entry().map(|e| e.source.name.clone()));
        self.selected = wanted
            .and_then(|name| self.position(&name))
            .or_else(|| (!self.entries.is_empty()).then_some(0));
        self.wanted = None;
        self.fill_defaults();
    }

    fn position(&self, name: &str) -> Option<usize> {
        let runnable = self
            .entries
            .iter()
            .position(|e| e.source.name == name && e.runnable());
        runnable.or_else(|| self.entries.iter().position(|e| e.source.name == name))
    }

    pub(super) fn select(&mut self, index: usize) {
        if index < self.entries.len() && self.selected != Some(index) {
            self.selected = Some(index);
            self.values.clear();
            self.focus = None;
            self.fill_defaults();
        }
    }

    fn fill_defaults(&mut self) {
        let Some(spec) = self.entry().and_then(|e| e.spec.clone()) else {
            return;
        };
        self.values.retain(|k, _| spec.input(k).is_some());
        for input in &spec.inputs {
            if let Some(default) = &input.default {
                self.values
                    .entry(input.name.clone())
                    .or_insert_with(|| default.clone());
            }
        }
        if self.focus.is_none() {
            self.focus = spec
                .inputs
                .iter()
                .find(|i| i.choices.is_empty())
                .map(|i| i.name.clone());
        }
    }

    pub(super) fn missing_required(&self) -> Vec<String> {
        self.entry()
            .and_then(|e| e.spec.as_ref())
            .map(|spec| {
                spec.inputs
                    .iter()
                    .filter(|i| i.required)
                    .filter(|i| self.values.get(&i.name).is_none_or(|v| v.trim().is_empty()))
                    .map(|i| i.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn text_inputs(&self) -> Vec<String> {
        self.entry()
            .and_then(|e| e.spec.as_ref())
            .map(|spec| {
                spec.inputs
                    .iter()
                    .filter(|i| i.choices.is_empty())
                    .map(|i| i.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn cycle_focus(&mut self, reverse: bool) {
        let names = self.text_inputs();
        if names.is_empty() {
            return;
        }
        let current = self
            .focus
            .as_ref()
            .and_then(|f| names.iter().position(|n| n == f));
        let next = match current {
            None => 0,
            Some(i) if reverse => (i + names.len() - 1) % names.len(),
            Some(i) => (i + 1) % names.len(),
        };
        self.focus = Some(names[next].clone());
    }

    pub(super) fn def(&self) -> Result<WorkflowDef, String> {
        let entry = self.entry().ok_or("Choose a workflow.")?;
        let catalog = self
            .catalog
            .as_ref()
            .ok_or("Workflows are still loading.")?;
        find_workflow(catalog, &self.trust, &entry.source.name).map_err(|err| err.to_string())
    }

    pub(super) fn refresh_preview(&mut self, env: Option<&SkillsEnv>, registry: &AgentRegistry) {
        self.preview = Some(self.compute_preview(env, registry));
    }

    fn compute_preview(
        &self,
        env: Option<&SkillsEnv>,
        registry: &AgentRegistry,
    ) -> Result<WorkflowPlan, String> {
        let def = self.def()?;
        let missing = self.missing_required();
        if !missing.is_empty() {
            return Err(format!(
                "Fill in {} to preview the team.",
                missing.join(", ")
            ));
        }
        let env = env.ok_or("Skills are unavailable in this window.")?;
        let repo = self.repo.clone().ok_or("Choose a working folder.")?;
        let issue = preview_issue(&def, &self.values);
        let personal = default_personal_templates_dir();
        build_plan(
            &def,
            &self.values,
            &PlanContext {
                repo: &repo,
                personal_templates: personal.as_deref(),
                registry,
                folder: workflow_folder(&def.source, &env.state_dir),
                issue,
            },
        )
        .map_err(|err| err.to_string())
    }
}

fn preview_issue(def: &WorkflowDef, values: &Inputs) -> Option<IssueContext> {
    if !def.spec.requires(Requirement::Jira) {
        return None;
    }
    let key = values.get("issue").cloned().unwrap_or_default();
    Some(IssueContext {
        branch: key.clone(),
        text: format!("Work on Jira issue {key}"),
    })
}

pub(super) fn missing_agents(
    plan: &WorkflowPlan,
    installed: Option<&HashSet<AgentKind>>,
) -> Vec<AgentKind> {
    let Some(installed) = installed else {
        return Vec::new();
    };
    let mut missing: Vec<AgentKind> = plan
        .members()
        .map(|m| m.agent.clone())
        .filter(|kind| !installed.contains(kind))
        .collect();
    missing.dedup();
    missing
}

pub(super) struct StartJob {
    pub(super) def: WorkflowDef,
    pub(in crate::ui) values: Inputs,
    pub(super) repo: PathBuf,
    pub(super) env: SkillsEnv,
    pub(super) registry: AgentRegistry,
    pub(super) jira: JiraEnv,
    pub(super) options: ReviewOptions,
}

impl StartJob {
    pub(super) fn prepare(self) -> Result<FolderLaunch, String> {
        let issue = self.issue()?;
        let folder = materialize_folder(&self.def.source, &self.env.state_dir)?;
        let personal = default_personal_templates_dir();
        let plan = build_plan(
            &self.def,
            &self.values,
            &PlanContext {
                repo: &self.repo,
                personal_templates: personal.as_deref(),
                registry: &self.registry,
                folder,
                issue,
            },
        )
        .map_err(|err| err.to_string())?;
        if self.def.spec.requires(Requirement::Git) {
            self.options
                .git(&self.repo, &["rev-parse", "--show-toplevel"])
                .map_err(|_| format!("{} is not a git repository", self.repo.display()))?;
        }
        let places = self.places(&plan)?;
        folder_launch(&plan, &places).ok_or_else(|| "The workflow has no members.".to_owned())
    }

    fn issue(&self) -> Result<Option<IssueContext>, String> {
        if !self.def.spec.requires(Requirement::Jira) {
            return Ok(None);
        }
        let key = self.values.get("issue").cloned().unwrap_or_default();
        let session = JiraSession::connect(&self.jira).map_err(|e| e.summary())?;
        let issue = session.issue(&key).map_err(|e| e.summary())?;
        let url = session.browse_url(&issue.key);
        Ok(Some(IssueContext {
            branch: branch_name(&issue.key, &issue.summary),
            text: first_message(&issue, url.as_deref()),
        }))
    }

    fn places(&self, plan: &WorkflowPlan) -> Result<Vec<MemberPlace>, String> {
        let shared = match &plan.team_worktree {
            Some(tree) => Some(
                ensure_named_worktree(&plan.repo, &tree.folder, &tree.branch, &self.options)?.path,
            ),
            None => None,
        };
        plan.members()
            .map(|member| {
                if member.own_worktree {
                    let made = create_git_worktree(&plan.repo, &plan.team, &member.label())
                        .map_err(|err| err.to_string())?;
                    return Ok(MemberPlace {
                        cwd: made.worktree_path.clone(),
                        worktree: Some(made.worktree_path),
                    });
                }
                let cwd = plan.member_cwd(member);
                let worktree = shared.clone().filter(|tree| *tree == cwd);
                Ok(MemberPlace { cwd, worktree })
            })
            .collect()
    }
}

pub(super) fn parse_action_inputs(params: &BTreeMap<String, String>) -> Inputs {
    params
        .iter()
        .filter_map(|(k, v)| Some((k.strip_prefix("input.")?.to_owned(), v.clone())))
        .collect()
}

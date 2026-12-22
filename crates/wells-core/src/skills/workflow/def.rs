use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::super::catalog::{Catalog, SkillKind, SkillSource, WORKFLOW_FILE};
use super::super::fsio::write_atomic;
use super::super::trust::{TrustState, TrustStore};
use super::super::{Scope, is_reserved_name};
use super::spec::{WorkflowSpec, parse_workflow_json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowError {
    Usage(String),
    NotFound(String),
    Invalid(String),
    Untrusted(String),
    Failed(String),
}

impl WorkflowError {
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => 2,
            _ => 1,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Usage(m) | Self::NotFound(m) | Self::Invalid(m) | Self::Untrusted(m) => m,
            Self::Failed(m) => m,
        }
    }
}

impl fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowDef {
    pub source: SkillSource,
    pub spec: WorkflowSpec,
    pub skill_body: String,
    pub recipe: Value,
}

impl WorkflowDef {
    pub fn template_text(&self, name: &str) -> Option<String> {
        let rel = format!("templates/{name}.md");
        if !self.source.files.iter().any(|f| f.rel == rel) {
            return None;
        }
        let bytes = self.source.read_file(&rel).ok()?;
        String::from_utf8(bytes).ok()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowEntry {
    pub source: SkillSource,
    pub spec: Option<WorkflowSpec>,
    pub trust: Option<TrustState>,
    pub problem: Option<String>,
}

impl WorkflowEntry {
    pub fn runnable(&self) -> bool {
        self.problem.is_none() && self.trust.is_none_or(|t| t == TrustState::Trusted)
    }
}

pub fn list_workflows(catalog: &Catalog, trust: &TrustStore) -> Vec<WorkflowEntry> {
    let mut entries: Vec<WorkflowEntry> = catalog
        .skills
        .iter()
        .filter(|s| s.kind == SkillKind::Workflow)
        .map(|source| {
            let loaded = match &source.invalid {
                Some(reason) => Err(WorkflowError::Invalid(reason.clone())),
                None => load_workflow(source),
            };
            WorkflowEntry {
                source: source.clone(),
                spec: loaded.as_ref().ok().map(|def| def.spec.clone()),
                trust: trust_state(catalog, trust, source),
                problem: loaded.err().map(|err| err.to_string()),
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        (
            a.source.scope != Scope::Builtin,
            a.source.scope,
            &a.source.name,
        )
            .cmp(&(
                b.source.scope != Scope::Builtin,
                b.source.scope,
                &b.source.name,
            ))
    });
    entries
}

pub fn trust_state(
    catalog: &Catalog,
    trust: &TrustStore,
    source: &SkillSource,
) -> Option<TrustState> {
    if source.scope != Scope::Project {
        return None;
    }
    let repo = catalog.project_root.as_deref()?;
    Some(trust.state(repo, &source.name, &source.tree_sha256))
}

pub fn find_workflow(
    catalog: &Catalog,
    trust: &TrustStore,
    name: &str,
) -> Result<WorkflowDef, WorkflowError> {
    let scope = is_reserved_name(name).then_some(Scope::Builtin);
    let source = catalog
        .find(name, scope)
        .filter(|s| s.kind == SkillKind::Workflow || !s.is_valid())
        .ok_or_else(|| {
            WorkflowError::NotFound(format!(
                "no workflow named `{name}`; list them with `wells workflow ls`"
            ))
        })?;
    if let Some(reason) = &source.invalid {
        return Err(WorkflowError::Invalid(format!(
            "{} workflow `{name}` is invalid: {reason}",
            source.scope.label()
        )));
    }
    if source.kind != SkillKind::Workflow {
        return Err(WorkflowError::NotFound(format!(
            "`{name}` is a skill without workflow.json, not a workflow"
        )));
    }
    match trust_state(catalog, trust, source) {
        None | Some(TrustState::Trusted) => {}
        Some(state) => return Err(untrusted(name, state, catalog.project_root.as_deref())),
    }
    load_workflow(source)
}

fn untrusted(name: &str, state: TrustState, repo: Option<&Path>) -> WorkflowError {
    let cwd = repo.map_or_else(String::new, |r| format!(" --cwd {}", r.display()));
    WorkflowError::Untrusted(format!(
        "project workflow `{name}` is {}; review it with `wells skill show {name}{cwd}`, then run `wells skill trust {name} --sha <tree sha256 from show>{cwd}`",
        state.as_str()
    ))
}

pub fn load_workflow(source: &SkillSource) -> Result<WorkflowDef, WorkflowError> {
    let invalid =
        |msg: String| WorkflowError::Invalid(format!("workflow `{}`: {msg}", source.name));
    let read = |rel: &str| -> Result<String, WorkflowError> {
        let bytes = source.read_file(rel).map_err(invalid)?;
        String::from_utf8(bytes).map_err(|_| invalid(format!("{rel} is not UTF-8")))
    };
    let spec = parse_workflow_json(&read(WORKFLOW_FILE)?).map_err(invalid)?;
    let recipe_text = read(&spec.recipe)?;
    let recipe: Value = serde_json::from_str(&recipe_text)
        .map_err(|err| invalid(format!("{} is not valid JSON: {err}", spec.recipe)))?;
    let skill_body = strip_frontmatter(&read("SKILL.md")?);
    Ok(WorkflowDef {
        source: source.clone(),
        spec,
        skill_body,
        recipe,
    })
}

pub fn strip_frontmatter(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text.strip_prefix("---\n") else {
        return text.trim().to_owned();
    };
    match rest.find("\n---") {
        Some(end) => {
            let after = &rest[end + 4..];
            after
                .split_once('\n')
                .map_or("", |(_, body)| body)
                .trim()
                .to_owned()
        }
        None => text.trim().to_owned(),
    }
}

pub fn workflow_folder(source: &SkillSource, state_dir: &Path) -> PathBuf {
    if source.scope == Scope::Builtin {
        state_dir.join("workflows").join(&source.name)
    } else {
        source.origin.clone()
    }
}

pub fn materialize_folder(source: &SkillSource, state_dir: &Path) -> Result<PathBuf, String> {
    let folder = workflow_folder(source, state_dir);
    if source.scope != Scope::Builtin {
        return Ok(folder);
    }
    for entry in &source.files {
        let bytes = source.read_file(&entry.rel)?;
        let path = folder.join(&entry.rel);
        if fs::read(&path).is_ok_and(|current| current == bytes) {
            continue;
        }
        write_atomic(&path, &bytes, false)?;
    }
    Ok(folder)
}

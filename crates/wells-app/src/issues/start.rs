use std::path::{Path, PathBuf};

use wells_core::jira::{Issue, first_message, is_issue_key, normalize_base_url};
use wells_core::templates::{
    AgentTemplate, FirstMessageMode, TemplateFormat, TemplateScope, load_template,
    render_template_preview_with_registry,
};
use wells_core::{AgentRegistry, CoreError};
use wells_protocol::AgentKind;

use crate::review::{OpenPlan, ReviewOptions, plan_open_url};

pub const ISSUE_TEMPLATE: &str = "issue";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueStartPlan {
    pub command: Vec<String>,
    pub agent_kind: AgentKind,
    pub first_message: String,
    pub template: Option<PathBuf>,
}

fn builtin_template(agent: AgentKind) -> AgentTemplate {
    AgentTemplate {
        name: ISSUE_TEMPLATE.to_owned(),
        scope: TemplateScope::Personal,
        format: TemplateFormat::Markdown,
        source_path: PathBuf::new(),
        description: Some("Built-in Jira issue start".to_owned()),
        agent: Some(agent),
        command: None,
        args: Vec::new(),
        cwd: None,
        labels: std::collections::BTreeMap::new(),
        first_message_mode: FirstMessageMode::Arg,
        ready_timeout_ms: None,
        ready_pattern: None,
        body: String::new(),
    }
}

pub fn plan_issue_start(
    issue: &Issue,
    url: Option<&str>,
    cwd: &Path,
    personal_dir: Option<&Path>,
    default_agent: AgentKind,
    registry: &AgentRegistry,
) -> Result<IssueStartPlan, String> {
    let template = match load_template(ISSUE_TEMPLATE, cwd, personal_dir) {
        Ok(template) => Some(template),
        Err(CoreError::TemplateNotFound { .. }) => None,
        Err(err) => return Err(format!("the `{ISSUE_TEMPLATE}` template is invalid: {err}")),
    };
    let source = template.as_ref().map(|t| t.source_path.clone());
    let template = template.unwrap_or_else(|| builtin_template(default_agent));
    let task = first_message(issue, url);
    let preview = render_template_preview_with_registry(
        &template,
        Some(&task),
        registry,
        Some(FirstMessageMode::Arg),
        None,
    );
    let first_message = preview.composed_message.clone().unwrap_or(task);
    let command = if source.is_none() && preview.agent_kind == AgentKind::Shell {
        preview.base_command
    } else {
        preview.command
    };
    Ok(IssueStartPlan {
        command,
        agent_kind: preview.agent_kind,
        first_message,
        template: source,
    })
}

pub fn plan_open_issue(options: &ReviewOptions, site: &str, key: &str) -> Result<OpenPlan, String> {
    if !is_issue_key(key) {
        return Err(format!("{key:?} is not a Jira issue key"));
    }
    let site = normalize_base_url(site)?;
    let url = format!("{site}/browse/{key}");
    if url.starts_with("https://") {
        return plan_open_url(options, &url);
    }
    let program = options.find("open").ok_or("`open` is not on PATH")?;
    Ok(OpenPlan {
        program,
        args: vec![url],
        label: "browser".to_owned(),
    })
}

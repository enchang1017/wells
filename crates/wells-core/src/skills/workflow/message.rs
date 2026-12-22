use std::fmt::Write as _;

use wells_protocol::TeamRole;

use super::def::WorkflowDef;
use super::plan::{IssueContext, PlannedMember, WorkflowPlan};
use crate::templates::compose_first_message;

pub fn worker_message(body: &str, task: Option<&str>) -> Option<String> {
    compose_first_message(body, task)
}

pub fn lead_message(
    def: &WorkflowDef,
    plan: &WorkflowPlan,
    template_body: &str,
    issue: Option<&IssueContext>,
) -> String {
    let mut sections: Vec<String> = vec![fill_placeholders(def.skill_body.trim(), plan)];
    if !template_body.trim().is_empty() {
        sections.push(template_body.trim().to_owned());
    }
    sections.push(inputs_section(plan));
    sections.push(team_section(plan));
    sections.push(format!(
        "## Workflow folder\n{}\nRead `templates/` and `references/` there when the steps above mention them.",
        plan.folder.display()
    ));
    if let Some(issue) = issue {
        sections.push(format!("## Issue\n{}", issue.text.trim()));
    }
    if let Some(task) = plan.lead.as_ref().and_then(|l| l.task.as_deref()) {
        sections.push(format!("## Task\n{}", task.trim()));
    }
    sections.retain(|s| !s.is_empty());
    sections.join("\n\n")
}

pub fn fill_placeholders(text: &str, plan: &WorkflowPlan) -> String {
    let mut out = text.replace("<team>", &plan.team);
    for (name, value) in plan.inputs.iter().filter(|(_, v)| !v.is_empty()) {
        out = out.replace(&format!("<{name}>"), value);
    }
    out
}

fn inputs_section(plan: &WorkflowPlan) -> String {
    let mut out = "## Inputs".to_owned();
    for (name, value) in &plan.inputs {
        let shown = if value.is_empty() { "(empty)" } else { value };
        let _ = write!(out, "\n- {name}: {shown}");
    }
    out
}

fn team_section(plan: &WorkflowPlan) -> String {
    let mut out = format!(
        "## Team\nTeam: {}\nWorkflow: {} ({})",
        plan.team,
        plan.workflow,
        plan.scope.label()
    );
    match &plan.team_worktree {
        Some(tree) => {
            let _ = write!(
                out,
                "\nWorktree: {} (branch {})",
                tree.path.display(),
                tree.branch
            );
        }
        None => {
            let _ = write!(out, "\nWorking folder: {}", plan.repo.display());
        }
    }
    out.push_str("\nMembers:");
    for member in plan.members() {
        let _ = write!(out, "\n- {}", member_line(plan, member));
    }
    out
}

fn member_line(plan: &WorkflowPlan, member: &PlannedMember) -> String {
    let role = match member.role {
        TeamRole::Lead => "lead (you)",
        _ => "worker",
    };
    let place = if member.own_worktree {
        "own worktree".to_owned()
    } else {
        plan.member_cwd(member).display().to_string()
    };
    format!(
        "{role} `{}` ({}) in {place}",
        member.label(),
        member.agent.as_str()
    )
}

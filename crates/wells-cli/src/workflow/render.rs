use std::fmt::Write as _;

use serde_json::{Value, json};
use wells_core::skills::workflow::{PlannedMember, WorkflowEntry, WorkflowPlan};
use wells_protocol::TeamRole;

pub fn entry_status(entry: &WorkflowEntry) -> Option<String> {
    if let Some(problem) = &entry.problem {
        return Some(format!("(invalid: {problem})"));
    }
    match entry.trust {
        Some(wells_core::skills::TrustState::Untrusted) => Some("(untrusted)".to_owned()),
        Some(wells_core::skills::TrustState::Changed) => {
            Some("(untrusted: changed since you trusted it)".to_owned())
        }
        _ => None,
    }
}

pub fn ls_table(entries: &[WorkflowEntry]) -> String {
    let rows: Vec<[String; 4]> = entries
        .iter()
        .map(|e| {
            let spec = e.spec.as_ref();
            let mut inputs = spec.map(|s| s.input_labels()).unwrap_or_default();
            if let Some(status) = entry_status(e) {
                inputs = format!("{inputs}   {status}").trim().to_owned();
            }
            [
                e.source.name.clone(),
                e.source.scope.label().to_owned(),
                spec.map(|s| s.title.clone())
                    .unwrap_or_else(|| "-".to_owned()),
                inputs,
            ]
        })
        .collect();
    let header = ["NAME", "SCOPE", "TITLE", "INPUTS"].map(str::to_owned);
    let widths: Vec<usize> = (0..3)
        .map(|i| {
            rows.iter()
                .map(|r| r[i].chars().count())
                .chain([header[i].len()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    std::iter::once(&header)
        .chain(rows.iter())
        .map(|r| {
            format!(
                "{:w0$}  {:w1$}  {:w2$}  {}",
                r[0],
                r[1],
                r[2],
                r[3],
                w0 = widths[0],
                w1 = widths[1],
                w2 = widths[2]
            )
            .trim_end()
            .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn ls_json(entries: &[WorkflowEntry]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|e| {
                json!({
                    "name": e.source.name,
                    "scope": e.source.scope,
                    "description": e.source.description,
                    "title": e.spec.as_ref().map(|s| s.title.clone()),
                    "inputs": e.spec.as_ref().map(|s| s.inputs.clone()).unwrap_or_default(),
                    "worktree": e.spec.as_ref().map(|s| s.worktree.as_str()),
                    "trust": e.trust.map(|t| t.as_str()),
                    "invalid": e.problem,
                    "runnable": e.runnable(),
                    "path": e.source.origin,
                })
            })
            .collect(),
    )
}

fn size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    }
}

fn member_line(member: &PlannedMember, missing: &[String]) -> String {
    let role = if member.role == TeamRole::Lead {
        "lead"
    } else {
        "worker"
    };
    let mut line = format!(
        "{role:<9} {:<12} {:<7}",
        member.label(),
        member.agent.as_str()
    );
    if let Some(template) = &member.template {
        let _ = write!(line, " template {template:<12}");
    }
    match &member.first_message {
        Some(message) => {
            let _ = write!(
                line,
                " first message {} ({})",
                size(message.len()),
                member.mode.as_str()
            );
        }
        None => line.push_str(" no first message"),
    }
    if member.own_worktree {
        line.push_str("  own worktree");
    }
    if missing.iter().any(|m| m == member.program()) {
        let _ = write!(line, "  ({} is not on PATH)", member.program());
    }
    line
}

pub fn plan_text(plan: &WorkflowPlan, missing: &[String]) -> String {
    let mut out = format!(
        "workflow  {} ({})\nteam      {}\n",
        plan.workflow,
        plan.scope.label(),
        plan.team
    );
    match &plan.team_worktree {
        Some(tree) => {
            let state = if tree.path.exists() {
                "existing"
            } else {
                "new"
            };
            let _ = writeln!(
                out,
                "worktree  {} ({state}, branch {})",
                tree.path.display(),
                tree.branch
            );
        }
        None => {
            let _ = writeln!(out, "folder    {}", plan.repo.display());
        }
    }
    for member in plan.members() {
        let _ = writeln!(out, "{}", member_line(member, missing));
    }
    out.trim_end().to_owned()
}

pub fn messages_text(plan: &WorkflowPlan) -> String {
    plan.members()
        .map(|m| {
            format!(
                "\n---- first message: {} ----\n{}",
                m.label(),
                m.first_message.as_deref().unwrap_or("(none)")
            )
        })
        .collect()
}

pub fn plan_json(plan: &WorkflowPlan, missing: &[String], warnings: &[String]) -> Value {
    let commands: Vec<Value> = plan
        .members()
        .map(|m| {
            json!({
                "name": m.label(),
                "command": m.command(),
                "cwd": plan.member_cwd(m),
            })
        })
        .collect();
    json!({
        "plan": plan,
        "commands": commands,
        "missing_programs": missing,
        "warnings": warnings,
    })
}

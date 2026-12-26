use serde_json::{Value, json};
use wells_core::skills::builtin::HERMES_REFERENCE;
use wells_core::skills::{Action, ApplyOutcome, ApplyReport, PlanItem, SyncPlan, TargetId};

use super::context::Ctx;

pub fn item_line(ctx: &Ctx, item: &PlanItem) -> String {
    let mut detail = match (&item.from_version, &item.to_version) {
        (Some(from), Some(to)) if item.action == Action::Update && from != to => {
            format!("{from} -> {to}")
        }
        (_, Some(to)) if item.action == Action::Create && item.target == Some(TargetId::Hermes) => {
            format!("{to} (+ {HERMES_REFERENCE})")
        }
        _ => String::new(),
    };
    if let Some(reason) = &item.reason
        && (detail.is_empty() || item.action != Action::Update)
    {
        detail = reason.clone();
    }
    format!(
        "  {:<9} {:<15} {:<31} {}",
        item.label(),
        item.name,
        ctx.short(&item.dir),
        detail
    )
    .trim_end()
    .to_owned()
}

pub fn print_plan(ctx: &Ctx, plan: &SyncPlan, report: Option<&ApplyReport>) {
    if report.is_none() {
        println!("plan (dry run, nothing written)");
    }
    for item in plan.items.iter().filter(|i| i.action != Action::Unchanged) {
        println!("{}", item_line(ctx, item));
    }
    if let Some(report) = report {
        for (item, err) in report.failures() {
            println!(
                "  failed    {:<15} {} {err}",
                item.name,
                ctx.short(&item.dir)
            );
        }
        for result in &report.results {
            if let Some(backup) = &result.backup {
                println!("  backup    {:<15} {}", result.item.name, ctx.short(backup));
            }
        }
        for warning in &report.warnings {
            eprintln!("warning: {warning}");
        }
    }
    println!("summary: {}", plan.summary());
}

fn result_of(report: Option<&ApplyReport>, item: &PlanItem) -> Value {
    let Some(report) = report else {
        return Value::Null;
    };
    report
        .results
        .iter()
        .find(|r| r.item.dir == item.dir && r.item.name == item.name)
        .map_or(Value::Null, |r| match &r.outcome {
            ApplyOutcome::Applied => json!({"status": "applied", "backup": r.backup}),
            ApplyOutcome::Skipped => json!({"status": "skipped"}),
            ApplyOutcome::Failed(err) => json!({"status": "failed", "error": err}),
        })
}

pub fn item_json(item: &PlanItem, report: Option<&ApplyReport>) -> Value {
    json!({
        "action": item.action.as_str(),
        "label": item.label(),
        "name": item.name,
        "scope": item.scope.as_str(),
        "target": item.target.map(|t| t.as_str()),
        "dir": item.dir,
        "reason": item.reason,
        "from_version": item.from_version,
        "to_version": item.to_version,
        "delete": item.delete,
        "force": item.force,
        "result": result_of(report, item),
    })
}

pub fn plan_json(plan: &SyncPlan, dry_run: bool, report: Option<&ApplyReport>) -> Value {
    json!({
        "dry_run": dry_run,
        "force": plan.force,
        "items": plan.items.iter().map(|i| item_json(i, report)).collect::<Vec<_>>(),
        "summary": plan.counts(),
        "needs_attention": plan.needs_attention(),
        "warnings": report.map(|r| r.warnings.clone()).unwrap_or_default(),
    })
}

pub fn report_ok(report: Option<&ApplyReport>) -> bool {
    report.is_none_or(|r| r.failures().next().is_none())
}

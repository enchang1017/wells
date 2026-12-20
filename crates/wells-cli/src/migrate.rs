//! `wells migrate herdr` and `wells migrate rollback` (F51, ADR-0045).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Subcommand, ValueEnum};
use serde_json::json;
use wells_core::RuntimePaths;
use wells_core::migrate::{
    ApplyOptions, ApplyReport, DaemonLayoutPort, Group, ItemStatus, LayoutPort, MigrateEnv, Plan,
    RollbackReport, apply_plan, build_plan, read_layout_view, rollback_last,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum GroupArg {
    Spaces,
    Templates,
    Settings,
    Keys,
}

impl From<GroupArg> for Group {
    fn from(arg: GroupArg) -> Self {
        match arg {
            GroupArg::Spaces => Self::Spaces,
            GroupArg::Templates => Self::Templates,
            GroupArg::Settings => Self::Settings,
            GroupArg::Keys => Self::Keys,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum MigrateCommand {
    /// Show what would be imported from Herdr (default), or import it with --apply.
    /// Herdr's files are only read; live terminals are never migrated.
    Herdr {
        /// Only show the plan (the default).
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
        /// Write the `import` items, journaled so `wells migrate rollback` can undo them.
        #[arg(long)]
        apply: bool,
        /// Limit to these groups.
        #[arg(long, value_enum, value_delimiter = ',')]
        only: Vec<GroupArg>,
        /// Replace conflicting Wells items too (the previous copies are kept for rollback).
        #[arg(long)]
        overwrite: bool,
        /// Herdr Spaces saved with `herdr-app ls > file.json`.
        #[arg(long, value_name = "FILE")]
        spaces_from: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Undo the last applied Herdr import.
    Rollback {
        /// Also restore files that changed after the import.
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
}

pub fn run_migrate_command(socket: Option<PathBuf>, action: MigrateCommand) -> ExitCode {
    let paths = match RuntimePaths::resolve(socket.as_deref()) {
        Ok(paths) => paths,
        Err(err) => return fail(&err.to_string()),
    };
    match action {
        MigrateCommand::Herdr {
            apply,
            only,
            overwrite,
            spaces_from,
            json,
            ..
        } => {
            let groups: BTreeSet<Group> = if only.is_empty() {
                Group::ALL.into_iter().collect()
            } else {
                only.into_iter().map(Group::from).collect()
            };
            let request = Request {
                apply,
                groups,
                overwrite,
                json,
            };
            run_herdr(&paths, spaces_from, &request)
        }
        MigrateCommand::Rollback { force, json } => run_rollback(&paths, force, json),
    }
}

struct Request {
    apply: bool,
    groups: BTreeSet<Group>,
    overwrite: bool,
    json: bool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as u64);
    nanos ^ (u64::from(std::process::id()) << 20)
}

fn fail(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::FAILURE
}

fn connect(socket: &Path) -> Option<DaemonLayoutPort> {
    DaemonLayoutPort::connect(socket).ok()
}

fn run_herdr(paths: &RuntimePaths, spaces_from: Option<PathBuf>, request: &Request) -> ExitCode {
    let env = match MigrateEnv::from_process(paths.state_dir.clone(), spaces_from) {
        Ok(env) => env,
        Err(err) => return fail(&err),
    };
    let mut port = connect(&paths.socket_path);
    let view = read_layout_view(port.as_mut().map(|p| p as &mut dyn LayoutPort));
    let mut plan = build_plan(&env, &view, seed());
    plan.items
        .retain(|item| request.groups.contains(&item.group));
    if !request.apply {
        print_plan(&plan, request);
        return ExitCode::SUCCESS;
    }
    let options = ApplyOptions {
        groups: request.groups.clone(),
        overwrite: request.overwrite,
        now_ms: now_ms(),
    };
    let report = apply_plan(
        &plan,
        &env,
        &options,
        port.as_mut().map(|p| p as &mut dyn LayoutPort),
    );
    print_apply(&plan, &report, request.json);
    if report.failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn summary_json(plan: &Plan) -> serde_json::Value {
    let summary: serde_json::Map<String, serde_json::Value> = plan
        .summary()
        .into_iter()
        .map(|(status, count)| (status_id(status).to_owned(), json!(count)))
        .collect();
    serde_json::Value::Object(summary)
}

fn status_id(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Import => "import",
        ItemStatus::AlreadyPresent => "already_present",
        ItemStatus::Conflict => "conflict",
        ItemStatus::Unsupported => "unsupported",
    }
}

fn print_plan(plan: &Plan, request: &Request) {
    if request.json {
        let value = json!({
            "mode": "dry_run",
            "notes": plan.notes,
            "sources": plan.sources,
            "summary": summary_json(plan),
            "items": plan.items,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
        return;
    }
    println!("Herdr import plan (dry run: nothing is written)\n");
    print!("{}", plan_text(plan));
    let ready = plan.applicable(&request.groups, request.overwrite);
    let conflicts = plan.summary()[&ItemStatus::Conflict];
    println!("\nRun `wells migrate herdr --apply` to import the {ready} item(s) marked import.");
    if conflicts > 0 && !request.overwrite {
        println!(
            "Conflicts are skipped; --overwrite replaces them and keeps the old copies for rollback."
        );
    }
}

fn plan_text(plan: &Plan) -> String {
    let mut out = String::new();
    for note in &plan.notes {
        out.push_str(&format!("Note: {note}\n"));
    }
    for group in Group::ALL {
        let items = plan.items_in(group);
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("\n{}\n", group.label()));
        for item in items {
            let target = item
                .target
                .as_deref()
                .map_or_else(String::new, |t| format!(" -> {t}"));
            out.push_str(&format!(
                "  {:<16} {}{target}\n  {:<16} {}\n",
                item.status.label(),
                item.key,
                "",
                item.reason
            ));
        }
    }
    let summary = plan.summary();
    let parts: Vec<String> = summary
        .iter()
        .map(|(status, count)| format!("{count} {}", status.label()))
        .collect();
    out.push_str(&format!("\nSummary: {}\n", parts.join(", ")));
    out
}

fn print_apply(plan: &Plan, report: &ApplyReport, json: bool) {
    if json {
        let value = json!({
            "mode": "apply",
            "notes": plan.notes,
            "summary": summary_json(plan),
            "items": plan.items,
            "result": report,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
        return;
    }
    println!("Applied {} item(s).", report.applied.len());
    for key in &report.applied {
        println!("  applied  {key}");
    }
    for failed in &report.failed {
        println!("  failed   {}: {}", failed.key, failed.error);
    }
    println!(
        "Skipped {} item(s) (already present, conflicts and unsupported).",
        report.skipped.len()
    );
    if let Some(journal) = &report.journal {
        println!("Journal: {}", journal.display());
        println!("Undo with `wells migrate rollback`.");
        println!("If Wells.app is open, reopen it to load imported shortcuts and preferences.");
    }
}

fn run_rollback(paths: &RuntimePaths, force: bool, json: bool) -> ExitCode {
    let mut port = connect(&paths.socket_path);
    let result = rollback_last(
        &paths.state_dir,
        force,
        port.as_mut().map(|p| p as &mut dyn LayoutPort),
        now_ms(),
    );
    match result {
        Ok(report) => {
            print_rollback(&report, json);
            ExitCode::SUCCESS
        }
        Err(err) => fail(&err),
    }
}

fn print_rollback(report: &RollbackReport, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(report).unwrap_or_default()
        );
        return;
    }
    for restored in &report.restored {
        println!("  restored {restored}");
    }
    for kept in &report.kept {
        println!("  kept     {}: {}", kept.target, kept.reason);
    }
    if report.complete {
        println!(
            "Rolled back the import recorded in {}.",
            report.journal.display()
        );
    } else {
        println!(
            "Partly rolled back; run `wells migrate rollback` again after resolving the kept items."
        );
    }
}

use std::path::Path;
use std::process::ExitCode;

use wells_core::skills::workflow::{WorkflowError, list_workflows};

use super::Request;
use super::prepare::{Mode, prepare, search_path};
use super::render::{ls_json, ls_table, messages_text, plan_json, plan_text};
use crate::skill::context::Ctx;

pub fn fail(err: &WorkflowError) -> ExitCode {
    eprintln!("error: {err}");
    ExitCode::from(err.exit_code())
}

pub fn handle_ls(cwd: Option<&Path>, json: bool) -> ExitCode {
    let loaded = match Ctx::resolve(cwd).and_then(|ctx| ctx.load()) {
        Ok(loaded) => loaded,
        Err(err) => return fail(&WorkflowError::Usage(err)),
    };
    let entries = list_workflows(&loaded.catalog, &loaded.trust);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&ls_json(&entries)).unwrap_or_default()
        );
    } else {
        println!("{}", ls_table(&entries));
    }
    ExitCode::SUCCESS
}

fn print_plan(req: &Request, with_messages: bool, footer: Option<&str>) -> ExitCode {
    let prepared = match prepare(req, Mode::Preview) {
        Ok(prepared) => prepared,
        Err(err) => return fail(&err),
    };
    let missing = prepared.plan.missing_programs(&search_path());
    if req.json {
        let doc = plan_json(&prepared.plan, &missing, &prepared.warnings);
        println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
        return ExitCode::SUCCESS;
    }
    for warning in &prepared.warnings {
        eprintln!("warning: {warning}");
    }
    println!("{}", plan_text(&prepared.plan, &missing));
    if with_messages {
        println!("{}", messages_text(&prepared.plan));
    }
    if let Some(footer) = footer {
        println!("{footer}");
    }
    ExitCode::SUCCESS
}

pub fn handle_show(req: &Request) -> ExitCode {
    print_plan(req, true, None)
}

pub fn handle_dry_run(req: &Request) -> ExitCode {
    print_plan(req, false, Some("dry run: nothing started"))
}

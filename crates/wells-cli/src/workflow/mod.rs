mod list;
mod prepare;
mod render;
mod run;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum WorkflowCommand {
    #[command(about = "List built-in, personal and project workflows with their inputs.")]
    Ls {
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },

    #[command(
        about = "Print a workflow's team plan and full first messages without starting anything."
    )]
    Show {
        name: String,
        #[arg(long = "input", value_name = "NAME=VALUE")]
        input: Vec<String>,
        #[arg(long, value_name = "TEXT")]
        task: Option<String>,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },

    #[command(
        about = "Start a workflow: create its team (and worktree), then launch the lead and workers."
    )]
    Run {
        name: String,
        #[arg(long = "input", value_name = "NAME=VALUE")]
        input: Vec<String>,
        #[arg(long, value_name = "TEXT")]
        task: Option<String>,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone)]
pub struct Request {
    pub name: String,
    pub input: Vec<String>,
    pub task: Option<String>,
    pub cwd: Option<PathBuf>,
    pub json: bool,
}

pub fn run_workflow_command(
    socket: Option<PathBuf>,
    autostart: bool,
    action: WorkflowCommand,
) -> ExitCode {
    match action {
        WorkflowCommand::Ls { cwd, json } => list::handle_ls(cwd.as_deref(), json),
        WorkflowCommand::Show {
            name,
            input,
            task,
            cwd,
            json,
        } => list::handle_show(&Request {
            name,
            input,
            task,
            cwd,
            json,
        }),
        WorkflowCommand::Run {
            name,
            input,
            task,
            cwd,
            dry_run,
            json,
        } => {
            let request = Request {
                name,
                input,
                task,
                cwd,
                json,
            };
            if dry_run {
                list::handle_dry_run(&request)
            } else {
                run::handle_run(socket, autostart, &request)
            }
        }
    }
}

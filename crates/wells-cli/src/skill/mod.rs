pub(crate) mod context;
mod hermes_cmd;
mod legacy;
mod list;
mod manage;
mod render;
mod sync_cmd;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SkillTarget {
    Agents,
    Claude,
    Codex,
    Agy,
    Hermes,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScopeArg {
    Builtin,
    Personal,
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    #[command(
        about = "List built-in, personal and project skills with their sync state per agent."
    )]
    Ls {
        #[arg(long, value_enum)]
        scope: Option<ScopeArg>,
        #[arg(long)]
        workflows: bool,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },

    #[command(about = "Show a skill's files, tree sha256, trust and per-agent state.")]
    Show {
        name: String,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },

    #[command(about = "Copy a skill folder into your personal (or project) skills and sync it.")]
    Add {
        folder: PathBuf,
        #[arg(long)]
        project: bool,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        no_sync: bool,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
    },

    #[command(about = "Delete a custom skill's source and the copies Wells wrote for it.")]
    Remove {
        name: String,
        #[arg(long)]
        project: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
    },

    #[command(about = "Turn syncing back on for a skill.")]
    Enable { name: String },

    #[command(about = "Stop syncing a skill; the next sync removes copies you have not edited.")]
    Disable { name: String },

    #[command(about = "Trust a project skill after reviewing it with `wells skill show`.")]
    Trust {
        name: String,
        #[arg(long, value_name = "PREFIX")]
        sha: String,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
    },

    #[command(about = "Withdraw trust from a project skill.")]
    Untrust {
        name: String,
        #[arg(long, value_name = "PREFIX")]
        sha: Option<String>,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
    },

    #[command(
        about = "Copy enabled skills into each agent's skills folder (handwritten folders are never touched)."
    )]
    Sync {
        #[arg(long, value_enum, default_value_t = SkillTarget::All)]
        target: SkillTarget,
        #[arg(long, value_name = "NAME")]
        only: Vec<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        force: bool,
        #[arg(long, value_enum, value_name = "on|off", conflicts_with_all = ["hermes_profile", "hermes_root"])]
        auto: Option<OnOff>,
        #[command(flatten)]
        hermes: hermes_cmd::HermesArgs,
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },

    #[command(
        about = "Print the built-in `wells` Agent Skill to stdout: `SKILL.md`, one `--file`, or `--all`."
    )]
    Print {
        #[arg(long, value_name = "RELPATH", conflicts_with = "all")]
        file: Option<String>,
        #[arg(long)]
        all: bool,
    },

    #[command(
        about = "Install or update the built-in `wells` skill (same as `sync --only wells`)."
    )]
    Install {
        #[arg(long, value_enum, default_value_t = SkillTarget::All)]
        target: SkillTarget,
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },

    #[command(about = "Check the state of every Wells-managed skill copy.")]
    Status {
        #[arg(long, value_enum, default_value_t = SkillTarget::All)]
        target: SkillTarget,
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
        #[command(flatten)]
        hermes: hermes_cmd::HermesArgs,
        #[arg(long)]
        json: bool,
    },

    #[command(
        about = "Remove the `wells` skill Wells wrote to a Hermes profile (edited copies are kept)."
    )]
    Uninstall {
        #[arg(long, value_enum)]
        target: SkillTarget,
        #[command(flatten)]
        hermes: hermes_cmd::HermesArgs,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
}

pub fn run_skill_command(action: SkillCommand) -> ExitCode {
    let result = match action {
        SkillCommand::Print { file, all } => return legacy::handle_print(file.as_deref(), all),
        SkillCommand::Install {
            dir: Some(dir),
            dry_run,
            json,
            ..
        } => return legacy::handle_install_dir(&dir, dry_run, json),
        SkillCommand::Status {
            dir: Some(dir),
            json,
            ..
        } => return legacy::handle_status_dir(&dir, json),
        SkillCommand::Install {
            target,
            dry_run,
            json,
            ..
        } => sync_cmd::install(target, dry_run, json),
        SkillCommand::Status {
            target,
            hermes,
            json,
            ..
        } => status(target, &hermes, json),
        SkillCommand::Uninstall {
            target,
            hermes,
            dry_run,
            json,
        } => uninstall(target, &hermes, dry_run, json),
        SkillCommand::Sync {
            target,
            only,
            dry_run,
            force,
            auto,
            hermes,
            cwd,
            json,
        } => match auto {
            Some(on) => manage::set_auto(on, json),
            None => sync(
                &sync_cmd::SyncArgs {
                    target,
                    only,
                    dry_run,
                    force,
                    cwd,
                    json,
                },
                &hermes,
            ),
        },
        other => dispatch_catalog(other),
    };
    finish(result)
}

fn sync(args: &sync_cmd::SyncArgs, hermes: &hermes_cmd::HermesArgs) -> Result<bool, String> {
    if !hermes.check_target(args.target)? {
        return sync_cmd::sync(args);
    }
    let options = hermes_cmd::SyncOptions {
        only: &args.only,
        force: args.force,
        dry_run: args.dry_run,
        json: args.json,
    };
    hermes_cmd::sync(hermes, &options)
}

fn status(
    target: SkillTarget,
    hermes: &hermes_cmd::HermesArgs,
    json: bool,
) -> Result<bool, String> {
    if hermes.check_target(target)? {
        hermes_cmd::status(hermes, json)
    } else {
        sync_cmd::status(target, json)
    }
}

fn uninstall(
    target: SkillTarget,
    hermes: &hermes_cmd::HermesArgs,
    dry_run: bool,
    json: bool,
) -> Result<bool, String> {
    if !hermes.check_target(target)? {
        return Err(
            "uninstall only supports --target hermes; use `wells skill disable <name>` and `wells skill sync` for the other agents"
                .to_owned(),
        );
    }
    hermes_cmd::uninstall(hermes, dry_run, json)
}

fn dispatch_catalog(action: SkillCommand) -> Result<bool, String> {
    match action {
        SkillCommand::Ls {
            scope,
            workflows,
            cwd,
            json,
        } => list::ls(scope, workflows, cwd, json),
        SkillCommand::Show { name, cwd, json } => list::show(&name, cwd, json),
        SkillCommand::Add {
            folder,
            project,
            name,
            no_sync,
            cwd,
        } => manage::add(&manage::AddArgs {
            folder,
            project,
            name,
            no_sync,
            cwd,
        }),
        SkillCommand::Remove {
            name,
            project,
            yes,
            cwd,
        } => manage::remove(&name, project, yes, cwd),
        SkillCommand::Enable { name } => manage::set_enabled(&name, true),
        SkillCommand::Disable { name } => manage::set_enabled(&name, false),
        SkillCommand::Trust { name, sha, cwd } => manage::trust(&name, &sha, cwd),
        SkillCommand::Untrust { name, sha, cwd } => manage::untrust(&name, sha.as_deref(), cwd),
        _ => Err("unsupported skill command".to_owned()),
    }
}

pub fn wells_outdated_hint() -> Option<String> {
    let ctx = context::Ctx::resolve_global().ok()?;
    let loaded = wells_core::skills::load_state(&ctx.env, None).ok()?;
    let states = wells_core::skills::wells_target_states(&ctx.env, &loaded);
    wells_core::skills::outdated_hint(&states)
}

fn finish(result: Result<bool, String>) -> ExitCode {
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

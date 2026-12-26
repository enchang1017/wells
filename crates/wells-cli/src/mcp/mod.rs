mod backend;
mod line_reader;
mod print_config;
mod protocol;
mod roots;
mod runner;
mod serve;
mod tools;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};
use tokio::io::{BufReader, stdin, stdout};
use wells_core::{AgentRegistry, RuntimePaths};
use wells_protocol::AgentKind;
use wells_protocol::collab::validate_collaborator_id;

use crate::collab::auth::load_auth;
use backend::DaemonBackend;
use roots::RootLimit;
use runner::CollabTools;
use tools::ToolPolicy;

#[derive(Debug, Subcommand)]
pub enum McpCommand {
    /// Serve Wells tools to an MCP client over stdin/stdout. Cannot wake Hermes: events are returned only when a tool is called inside an active turn.
    Serve {
        /// Registered collaborator to act as.
        #[arg(long = "as", value_name = "ID", value_parser = parse_id)]
        as_id: String,

        /// Also offer the tools that dispatch, message, acknowledge and close tasks.
        #[arg(long)]
        allow_mutate: bool,

        /// Only allow new tasks under this directory (repeatable; can only narrow the registered roots).
        #[arg(long = "root", value_name = "DIR")]
        roots: Vec<PathBuf>,
    },

    /// Print a suggested MCP client command without running it or changing any file.
    PrintConfig {
        /// MCP client to print the command for.
        client: McpClientKind,

        /// Registered collaborator the client will act as.
        #[arg(long = "as", value_name = "ID", value_parser = parse_id)]
        as_id: String,

        /// Hermes profile to add the server to.
        #[arg(long, value_name = "NAME", value_parser = parse_profile)]
        profile: Option<String>,

        /// Suggest a server that can also change tasks.
        #[arg(long)]
        allow_mutate: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum McpClientKind {
    Hermes,
}

fn parse_id(raw: &str) -> Result<String, String> {
    validate_collaborator_id(raw).map(|()| raw.to_owned())
}

fn parse_profile(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() || raw.starts_with('-') {
        return Err("profile must be a name".to_owned());
    }
    Ok(raw.to_owned())
}

pub fn run(socket: Option<PathBuf>, action: McpCommand) -> ExitCode {
    let outcome = match action {
        McpCommand::Serve {
            as_id,
            allow_mutate,
            roots,
        } => run_server(socket, as_id, allow_mutate, &roots),
        McpCommand::PrintConfig {
            client: McpClientKind::Hermes,
            as_id,
            profile,
            allow_mutate,
        } => print_hermes_config(&as_id, profile.as_deref(), allow_mutate),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn print_hermes_config(id: &str, profile: Option<&str>, allow_mutate: bool) -> Result<(), String> {
    let wells =
        std::env::current_exe().map_err(|err| format!("cannot locate the wells binary: {err}"))?;
    print!(
        "{}",
        print_config::hermes_config(&wells, id, profile, allow_mutate)
    );
    Ok(())
}

fn run_server(
    socket: Option<PathBuf>,
    collaborator: String,
    allow_mutate: bool,
    roots: &[PathBuf],
) -> Result<(), String> {
    let paths = RuntimePaths::resolve(socket.as_deref()).map_err(|err| err.to_string())?;
    let policy = ToolPolicy {
        allow_mutate,
        agents: allowed_agents(),
        roots: RootLimit::new(roots)?,
    };
    let runner = CollabTools {
        load_auth,
        backend: DaemonBackend::new(paths),
        collaborator,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))?;
    let served = runtime.block_on(serve::serve(
        runner,
        policy,
        BufReader::new(stdin()),
        stdout(),
    ));
    runtime.shutdown_background();
    served.map_err(|err| format!("MCP connection failed: {err}"))
}

fn allowed_agents() -> Vec<String> {
    AgentRegistry::load_default()
        .list()
        .iter()
        .filter(|adapter| adapter.kind != AgentKind::Shell)
        .map(|adapter| adapter.kind.as_str().to_owned())
        .collect()
}

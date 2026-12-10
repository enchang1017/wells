use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde_json::json;
use wells_core::{
    CoreError, DEFAULT_RPC_TIMEOUT, DEFAULT_STOP_TIMEOUT, DaemonServer, RuntimePaths,
    ensure_running, probe_daemon, stop_daemon,
};
use wells_protocol::{PROTOCOL_VERSION, ServerStatusResult};

/// `wells` — macOS-first persistent terminal runtime for AI coding agents.
#[derive(Debug, Parser)]
#[command(name = "wells", version, about)]
struct Cli {
    /// Override the daemon Unix Domain Socket path (takes precedence over WELLS_SOCKET).
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Do not automatically start the background daemon when running client commands.
    #[arg(long, global = true)]
    no_autostart: bool,

    /// Print protocol version and exit.
    #[arg(long)]
    protocol_version: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

impl Cli {
    fn autostart_enabled(&self) -> bool {
        !self.no_autostart
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Export the machine-readable OpenRPC 1.3.2 JSON schema to stdout.
    Schema {
        /// Output compact single-line JSON instead of pretty-printed JSON.
        #[arg(long)]
        compact: bool,
    },

    /// Manage the persistent `wells` background daemon.
    Server {
        #[command(subcommand)]
        action: ServerCommand,
    },
}

#[derive(Debug, Subcommand)]
enum ServerCommand {
    /// Start the background daemon (idempotent if already running).
    Start {
        /// Run the daemon in the foreground instead of detaching (useful for debugging and launchd).
        #[arg(long)]
        foreground: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Gracefully stop the running background daemon.
    Stop {
        /// Force-terminate any active sessions during shutdown.
        #[arg(long)]
        force: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Show the current status of the background daemon.
    Status {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Internal daemon entrypoint executed by `wells server start` or `launchd`.
    #[command(hide = true)]
    Run {
        /// Indicates the process was detached into the background (ignores SIGHUP).
        #[arg(long)]
        daemonized: bool,

        /// Explicit foreground flag (accepted for `launchd` compatibility).
        #[arg(long)]
        foreground: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if cli.protocol_version {
        println!("{PROTOCOL_VERSION}");
        return ExitCode::SUCCESS;
    }

    // Read flag so global `--no-autostart` stays wired for F03+ client commands.
    let _autostart = cli.autostart_enabled();

    match cli.command {
        Some(Commands::Schema { compact }) => {
            let schema = wells_protocol::openrpc_schema();
            let rendered = if compact {
                serde_json::to_string(&schema)
            } else {
                serde_json::to_string_pretty(&schema)
            }
            .expect("OpenRPC schema serialization must succeed");
            println!("{rendered}");
            ExitCode::SUCCESS
        }
        Some(Commands::Server { action }) => run_server_command(cli.socket, action),
        None => {
            println!(
                "wells {} (protocol {}) — run `wells --help` or `wells schema`.",
                env!("CARGO_PKG_VERSION"),
                PROTOCOL_VERSION
            );
            ExitCode::SUCCESS
        }
    }
}

fn run_server_command(socket_override: Option<PathBuf>, action: ServerCommand) -> ExitCode {
    let paths = match RuntimePaths::resolve(socket_override.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let multi_thread = matches!(
        action,
        ServerCommand::Run { .. }
            | ServerCommand::Start {
                foreground: true,
                ..
            }
    );

    let runtime = if multi_thread {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    };

    let runtime = match runtime {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    runtime.block_on(async move {
        match action {
            ServerCommand::Start { foreground, json } => {
                handle_server_start(paths, socket_override, foreground, json).await
            }
            ServerCommand::Stop { force, json } => handle_server_stop(paths, force, json).await,
            ServerCommand::Status { json } => handle_server_status(paths, json).await,
            ServerCommand::Run {
                daemonized,
                foreground,
            } => handle_server_run(paths, daemonized && !foreground).await,
        }
    })
}

async fn handle_server_start(
    paths: RuntimePaths,
    socket_override: Option<PathBuf>,
    foreground: bool,
    as_json: bool,
) -> ExitCode {
    if foreground {
        let server = match DaemonServer::bind(paths).await {
            Ok(server) => server,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        };

        let status = ServerStatusResult {
            protocol_version: PROTOCOL_VERSION.to_owned(),
            server_version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: std::process::id(),
            uptime_ms: 0,
            session_count: 0,
            running_session_count: 0,
            socket_path: server.paths().socket_path.to_string_lossy().into_owned(),
        };

        if as_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&status).expect("status JSON serialization")
            );
        } else {
            eprintln!(
                "wells daemon listening on {} (pid {})",
                status.socket_path, status.pid
            );
        }

        return match server.run_with_signals(false).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let exe_path = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("error: failed to locate current `wells` executable: {err}");
            return ExitCode::FAILURE;
        }
    };

    match ensure_running(&exe_path, &paths, socket_override.as_deref(), true).await {
        Ok(status) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status).expect("status JSON serialization")
                );
            } else {
                println!(
                    "wells daemon running (pid: {}, socket: {})",
                    status.pid, status.socket_path
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn handle_server_run(paths: RuntimePaths, ignore_sighup: bool) -> ExitCode {
    let server = match DaemonServer::bind(paths).await {
        Ok(server) => server,
        Err(CoreError::DaemonAlreadyRunning { socket_path, pid }) => {
            match pid {
                Some(p) => eprintln!(
                    "wells daemon already running on {} (pid {p})",
                    socket_path.display()
                ),
                None => eprintln!("wells daemon already running on {}", socket_path.display()),
            }
            return ExitCode::FAILURE;
        }
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    match server.run_with_signals(ignore_sighup).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn handle_server_stop(paths: RuntimePaths, force: bool, as_json: bool) -> ExitCode {
    match stop_daemon(&paths, force, DEFAULT_STOP_TIMEOUT).await {
        Ok(outcome) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&outcome).expect("stop outcome serialization")
                );
            } else if outcome.was_running {
                match outcome.pid {
                    Some(pid) => println!("wells daemon stopped (pid: {pid})"),
                    None => println!("wells daemon stopped"),
                }
            } else {
                println!("wells daemon is not running");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn handle_server_status(paths: RuntimePaths, as_json: bool) -> ExitCode {
    match probe_daemon(&paths.socket_path, DEFAULT_RPC_TIMEOUT).await {
        Ok(Some(status)) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status).expect("status JSON serialization")
                );
            } else {
                print_status_table(&status);
            }
            ExitCode::SUCCESS
        }
        Ok(None) => {
            let socket_str = paths.socket_path.to_string_lossy();
            if as_json {
                let doc = json!({
                    "running": false,
                    "socket_path": socket_str,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&doc).expect("not-running JSON serialization")
                );
            } else {
                eprintln!("wells daemon is not running (socket: {socket_str})");
            }
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn print_status_table(status: &ServerStatusResult) {
    println!("Status:           running");
    println!("PID:              {}", status.pid);
    println!("Server version:   {}", status.server_version);
    println!("Protocol version: {}", status.protocol_version);
    println!("Uptime:           {}ms", status.uptime_ms);
    println!(
        "Sessions:         {} total ({} running)",
        status.session_count, status.running_session_count
    );
    println!("Socket:           {}", status.socket_path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_global_flags_and_server_subcommands() {
        let cli = Cli::try_parse_from([
            "wells",
            "--socket",
            "/tmp/custom.sock",
            "--no-autostart",
            "server",
            "status",
            "--json",
        ])
        .expect("parse server status");
        assert_eq!(cli.socket, Some(PathBuf::from("/tmp/custom.sock")));
        assert!(!cli.autostart_enabled());
        assert!(matches!(
            cli.command,
            Some(Commands::Server {
                action: ServerCommand::Status { json: true }
            })
        ));

        let start = Cli::try_parse_from(["wells", "server", "start", "--foreground", "--json"])
            .expect("parse server start");
        assert!(start.autostart_enabled());
        assert!(matches!(
            start.command,
            Some(Commands::Server {
                action: ServerCommand::Start {
                    foreground: true,
                    json: true
                }
            })
        ));

        let run = Cli::try_parse_from([
            "wells",
            "server",
            "run",
            "--daemonized",
            "--socket",
            "/tmp/d.sock",
        ])
        .expect("parse hidden server run");
        assert_eq!(run.socket, Some(PathBuf::from("/tmp/d.sock")));
        assert!(matches!(
            run.command,
            Some(Commands::Server {
                action: ServerCommand::Run {
                    daemonized: true,
                    foreground: false
                }
            })
        ));

        let stop =
            Cli::try_parse_from(["wells", "server", "stop", "--force", "--json"]).expect("stop");
        assert!(matches!(
            stop.command,
            Some(Commands::Server {
                action: ServerCommand::Stop {
                    force: true,
                    json: true
                }
            })
        ));
    }

    #[test]
    fn core_and_harness_agree_on_macos_socket_path_limit() {
        assert_eq!(
            wells_core::MACOS_SUN_PATH_LIMIT,
            wells_test_harness::MACOS_SUN_PATH_LIMIT
        );
    }
}

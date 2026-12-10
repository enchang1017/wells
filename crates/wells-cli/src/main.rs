use clap::{Parser, Subcommand};

/// `wells` — macOS-first persistent terminal runtime for AI coding agents.
#[derive(Debug, Parser)]
#[command(name = "wells", version, about)]
struct Cli {
    /// Print protocol version and exit.
    #[arg(long)]
    protocol_version: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Export the machine-readable OpenRPC 1.3.2 JSON schema to stdout.
    Schema {
        /// Output compact single-line JSON instead of pretty-printed JSON.
        #[arg(long)]
        compact: bool,
    },
}

fn main() {
    let cli = Cli::parse();

    if cli.protocol_version {
        println!("{}", wells_protocol::PROTOCOL_VERSION);
        return;
    }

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
        }
        None => {
            println!(
                "wells {} (protocol {}) — run `wells --help` or `wells schema`.",
                env!("CARGO_PKG_VERSION"),
                wells_protocol::PROTOCOL_VERSION
            );
        }
    }
}

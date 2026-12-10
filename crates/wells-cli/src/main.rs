use clap::Parser;

/// `wells` — macOS-first persistent terminal runtime for AI coding agents.
#[derive(Debug, Parser)]
#[command(name = "wells", version, about)]
struct Cli {
    /// Print protocol version and exit.
    #[arg(long)]
    protocol_version: bool,
}

fn main() {
    let cli = Cli::parse();
    if cli.protocol_version {
        println!("{}", wells_protocol::PROTOCOL_VERSION);
    } else {
        println!(
            "wells {} (protocol {}) — F00 harness ready; claim F01+ in features/ to build commands.",
            env!("CARGO_PKG_VERSION"),
            wells_protocol::PROTOCOL_VERSION
        );
    }
}

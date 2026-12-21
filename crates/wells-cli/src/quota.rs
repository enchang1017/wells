use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use clap::Subcommand;
use wells_core::DaemonServer;
use wells_core::quota::{StatuslineHook, capture_statusline, decode_chain};

const STDIN_MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Subcommand)]
pub enum QuotaCommand {
    Statusline {
        #[arg(long, value_name = "PATH")]
        out: PathBuf,
        #[arg(long, value_name = "BASE64URL")]
        chain: Option<String>,
    },
}

pub fn enable_statusline_hook(server: &DaemonServer) {
    let Ok(bin) = std::env::current_exe() else {
        eprintln!("wells: quota statusline disabled: cannot locate the wells binary");
        return;
    };
    if let Some(hook) = StatuslineHook::from_env(bin, server.paths().state_dir.clone()) {
        server.sessions().enable_quota_statusline(hook);
    }
}

pub fn run_quota_command(action: QuotaCommand) -> ExitCode {
    match action {
        QuotaCommand::Statusline { out, chain } => run_statusline(&out, chain.as_deref()),
    }
}

fn run_statusline(out: &std::path::Path, chain: Option<&str>) -> ExitCode {
    let mut input = Vec::new();
    if let Err(err) = std::io::stdin()
        .take(STDIN_MAX_BYTES)
        .read_to_end(&mut input)
    {
        eprintln!("wells quota statusline: cannot read stdin: {err}");
    }
    let now = i64::try_from(wells_core::now_epoch_ms() / 1000).unwrap_or(0);
    if let Err(err) = capture_statusline(&input, out, now) {
        eprintln!("wells quota statusline: cannot save usage: {err}");
    }
    let Some(encoded) = chain else {
        return ExitCode::SUCCESS;
    };
    let Some(command) = decode_chain(encoded) else {
        eprintln!("wells quota statusline: the original statusLine command is not readable");
        return ExitCode::FAILURE;
    };
    run_original(&command, &input)
}

fn run_original(command: &str, input: &[u8]) -> ExitCode {
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(err) => {
            eprintln!("wells quota statusline: cannot run the original statusLine: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(mut stdin) = child.stdin.take()
        && let Err(err) = stdin.write_all(input)
        && err.kind() != std::io::ErrorKind::BrokenPipe
    {
        eprintln!("wells quota statusline: cannot pass stdin on: {err}");
    }
    match child.wait() {
        Ok(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .map_or(ExitCode::FAILURE, ExitCode::from),
        Err(err) => {
            eprintln!("wells quota statusline: the original statusLine failed: {err}");
            ExitCode::FAILURE
        }
    }
}

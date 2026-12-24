use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use clap::Subcommand;
use wells_core::quota::{
    StatuslineHook, capture_statusline, decode_chain, marker_holds, save_marker,
    session_marker_path, statusline_session_id,
};
use wells_core::{DaemonClient, DaemonServer, RuntimePaths};
use wells_protocol::SessionUpdateMetaParams;

const STDIN_MAX_BYTES: u64 = 1024 * 1024;
const BIND_TIMEOUT: Duration = Duration::from_millis(500);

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
    let binding = spawn_session_bind(&input, out);
    let code = run_chain(chain, &input);
    if let Some(handle) = binding
        && handle.join().is_err()
    {
        eprintln!("wells quota statusline: saving the Claude session id panicked");
    }
    code
}

fn run_chain(chain: Option<&str>, input: &[u8]) -> ExitCode {
    let Some(encoded) = chain else {
        return ExitCode::SUCCESS;
    };
    let Some(command) = decode_chain(encoded) else {
        eprintln!("wells quota statusline: the original statusLine command is not readable");
        return ExitCode::FAILURE;
    };
    run_original(&command, input)
}

fn spawn_session_bind(input: &[u8], out: &Path) -> Option<std::thread::JoinHandle<()>> {
    let wells_id = std::env::var("WELLS_SESSION_ID").ok()?;
    let claude_id = statusline_session_id(input)?;
    let marker = session_marker_path(out, &wells_id)?;
    if marker_holds(&marker, &claude_id) {
        return None;
    }
    let spawned = std::thread::Builder::new()
        .name("wells-statusline-bind".into())
        .spawn(move || bind_session(&marker, &wells_id, &claude_id));
    match spawned {
        Ok(handle) => Some(handle),
        Err(err) => {
            eprintln!("wells quota statusline: cannot save the Claude session id: {err}");
            None
        }
    }
}

fn bind_session(marker: &Path, wells_id: &str, claude_id: &str) {
    if let Err(err) = send_session_hash(wells_id, claude_id) {
        eprintln!("wells quota statusline: cannot save the Claude session id: {err}");
        return;
    }
    if let Err(err) = save_marker(marker, claude_id) {
        eprintln!("wells quota statusline: cannot remember the Claude session id: {err}");
    }
}

fn send_session_hash(wells_id: &str, claude_id: &str) -> Result<(), String> {
    let paths = RuntimePaths::resolve(None).map_err(|err| err.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?;
    let params = SessionUpdateMetaParams {
        target: wells_id.to_owned(),
        agent_session_hash: Some(claude_id.to_owned()),
        ..SessionUpdateMetaParams::default()
    };
    runtime.block_on(async {
        let connect = DaemonClient::connect(&paths.socket_path);
        let client = tokio::time::timeout(BIND_TIMEOUT, connect)
            .await
            .map_err(|_| "the daemon did not answer in time".to_owned())?
            .map_err(|err| err.to_string())?;
        client
            .with_timeout(BIND_TIMEOUT)
            .session_update_meta(&params)
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    })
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

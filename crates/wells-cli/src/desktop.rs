//! `wells desktop` — inspect and drive running Wells desktop windows over the per-process
//! desktop control socket (F41, ADR-0031).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Subcommand};
use serde_json::{Value, json};
use wells_core::desktop_control::{
    DesktopClient, DesktopClientError, DesktopEndpoint, scan_desktop_endpoints,
};
use wells_core::{RuntimePaths, is_process_alive};
use wells_protocol::JsonRpcError;
use wells_protocol::desktop::{
    DesktopActionsResult, DesktopCaptureResult, DesktopDiagnosticsResult, DesktopRunActionResult,
    DesktopSelection, DesktopWindowsResult, desktop_error_code, desktop_method,
};

use crate::desktop_capture::{run_screencapture, save_screenshot};
use crate::desktop_output as output;

pub(crate) const EXIT_NOT_RUNNING: u8 = 3;
pub(crate) const EXIT_NO_WINDOW: u8 = 4;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Args)]
pub struct TargetArgs {
    /// Window to target: `ID` or `PID:ID` from `wells desktop windows` (default: focused window).
    #[arg(long, value_name = "WINDOW")]
    window: Option<String>,

    /// Output JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
pub enum DesktopCommand {
    /// List open Wells desktop windows with their ids, bounds and active Space/tab.
    Windows {
        /// Output JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the selection state: Space, tab, focused pane/session, surface and open overlays.
    State {
        #[command(flatten)]
        target: TargetArgs,
    },
    /// List registered UI actions and whether each can run right now.
    Actions {
        #[command(flatten)]
        target: TargetArgs,
        /// Only list actions that are currently available.
        #[arg(long)]
        available: bool,
    },
    /// Run a registered UI action (e.g. `pane.split_right`, `space.new --param name=api`).
    Run {
        /// Action id from `wells desktop actions`.
        action_id: String,
        /// Action parameter as KEY=VALUE (repeatable).
        #[arg(long = "param", short = 'p', value_name = "K=V")]
        params: Vec<String>,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Save a PNG screenshot of a window; `--redact` masks terminal and session content.
    Screenshot {
        /// Destination `.png` path.
        path: PathBuf,
        /// Mask terminal panes, dashboards, history and session lists before saving.
        #[arg(long)]
        redact: bool,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Locate problems: desktop endpoints, daemon connection, warnings and recent UI errors.
    Diagnose {
        #[command(flatten)]
        target: TargetArgs,
    },
}

/// Failure categories with distinct exit codes.
#[derive(Debug)]
pub(crate) enum DesktopCliError {
    NotRunning(String),
    NoWindow(String),
    Usage(String),
    Remote(JsonRpcError),
    Failed(String),
}

impl DesktopCliError {
    fn exit_code(&self) -> ExitCode {
        match self {
            Self::NotRunning(_) => ExitCode::from(EXIT_NOT_RUNNING),
            Self::NoWindow(_) => ExitCode::from(EXIT_NO_WINDOW),
            Self::Remote(err) if err.code == desktop_error_code::NO_WINDOW => {
                ExitCode::from(EXIT_NO_WINDOW)
            }
            _ => ExitCode::FAILURE,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::NotRunning(m) | Self::NoWindow(m) | Self::Usage(m) | Self::Failed(m) => m.clone(),
            Self::Remote(err) => err.message.clone(),
        }
    }

    fn code(&self) -> Option<i32> {
        match self {
            Self::Remote(err) => Some(err.code),
            _ => None,
        }
    }
}

impl From<DesktopClientError> for DesktopCliError {
    fn from(err: DesktopClientError) -> Self {
        match err {
            DesktopClientError::Remote(remote) => Self::Remote(remote),
            other => Self::Failed(other.to_string()),
        }
    }
}

/// Window selector parsed from `--window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowSelector {
    pub pid: Option<u32>,
    pub window: u64,
}

pub(crate) fn parse_window_selector(raw: &str) -> Result<WindowSelector, String> {
    let invalid = || format!("invalid --window `{raw}`: expected ID or PID:ID");
    match raw.trim().split_once(':') {
        Some((pid, window)) => Ok(WindowSelector {
            pid: Some(pid.parse().ok().filter(|p| *p > 0).ok_or_else(invalid)?),
            window: window.parse().map_err(|_| invalid())?,
        }),
        None => Ok(WindowSelector {
            pid: None,
            window: raw.trim().parse().map_err(|_| invalid())?,
        }),
    }
}

pub(crate) fn parse_param_pairs(raw: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut params = BTreeMap::new();
    for pair in raw {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| format!("invalid --param `{pair}`: expected KEY=VALUE"))?;
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("invalid --param `{pair}`: empty key"));
        }
        if params.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(format!("duplicate --param `{key}`"));
        }
    }
    Ok(params)
}

/// Windows (id, focused) reported by one process, used to pick an endpoint.
pub(crate) struct ProcessWindows {
    pub pid: u32,
    pub windows: Vec<(u64, bool)>,
}

/// Picks which process to talk to for a selector; returns its index and window id.
pub(crate) fn choose_process(
    processes: &[ProcessWindows],
    selector: Option<WindowSelector>,
) -> Result<(usize, Option<u64>), DesktopCliError> {
    let has = |p: &ProcessWindows, id: u64| p.windows.iter().any(|(w, _)| *w == id);
    match selector {
        Some(WindowSelector {
            pid: Some(pid),
            window,
        }) => processes
            .iter()
            .position(|p| p.pid == pid)
            .map(|index| (index, Some(window)))
            .ok_or_else(|| {
                DesktopCliError::Usage(format!("no running Wells process has pid {pid}"))
            }),
        Some(WindowSelector { pid: None, window }) => {
            let matches: Vec<usize> = (0..processes.len())
                .filter(|i| has(&processes[*i], window))
                .collect();
            match matches.as_slice() {
                [index] => Ok((*index, Some(window))),
                [] if processes.len() == 1 => Ok((0, Some(window))),
                [] => Err(DesktopCliError::Usage(format!(
                    "no open window has id {window}"
                ))),
                _ => Err(DesktopCliError::Usage(format!(
                    "window id {window} exists in several Wells processes; pass --window PID:{window}"
                ))),
            }
        }
        None if processes.len() <= 1 => Ok((0, None)),
        None => {
            let focused = processes
                .iter()
                .position(|p| p.windows.iter().any(|(_, focused)| *focused));
            let first_with_window = processes.iter().position(|p| !p.windows.is_empty());
            Ok((focused.or(first_with_window).unwrap_or(0), None))
        }
    }
}

struct Connection {
    endpoint: DesktopEndpoint,
    client: DesktopClient,
}

fn not_running_message(paths: &RuntimePaths, stale: usize) -> String {
    let dir = paths
        .socket_path
        .parent()
        .map(Path::display)
        .map(|d| d.to_string())
        .unwrap_or_default();
    let stale_note = if stale > 0 {
        format!(" ({stale} stale desktop socket(s) ignored)")
    } else {
        String::new()
    };
    format!("Wells.app is not running: no desktop control socket in {dir}{stale_note}")
}

fn connect_all(paths: &RuntimePaths) -> Result<Vec<Connection>, DesktopCliError> {
    let endpoints = scan_desktop_endpoints(&paths.socket_path, is_process_alive)
        .map_err(|err| DesktopCliError::Failed(format!("cannot scan desktop sockets: {err}")))?;
    let mut stale = 0;
    let mut connections = Vec::new();
    for endpoint in endpoints {
        if !endpoint.alive {
            stale += 1;
            continue;
        }
        match DesktopClient::connect(&endpoint.path, CLIENT_TIMEOUT) {
            Ok(client) => connections.push(Connection { endpoint, client }),
            Err(_) => stale += 1,
        }
    }
    if connections.is_empty() {
        return Err(DesktopCliError::NotRunning(not_running_message(
            paths, stale,
        )));
    }
    Ok(connections)
}

fn process_windows(connection: &mut Connection) -> Result<ProcessWindows, DesktopCliError> {
    let windows = match connection.client.call(desktop_method::WINDOWS, None) {
        Ok(value) => serde_json::from_value::<DesktopWindowsResult>(value)
            .map_err(|err| DesktopCliError::Failed(format!("bad windows reply: {err}")))?
            .windows
            .into_iter()
            .map(|w| (w.id, w.focused))
            .collect(),
        Err(DesktopClientError::Remote(err)) if err.code == desktop_error_code::NO_WINDOW => {
            Vec::new()
        }
        Err(err) => return Err(err.into()),
    };
    Ok(ProcessWindows {
        pid: connection.endpoint.pid,
        windows,
    })
}

fn call_target(
    paths: &RuntimePaths,
    window: Option<&str>,
    method: &str,
    mut params: Value,
) -> Result<Value, DesktopCliError> {
    let selector = window
        .map(parse_window_selector)
        .transpose()
        .map_err(DesktopCliError::Usage)?;
    let mut connections = connect_all(paths)?;
    let processes = if connections.len() > 1 {
        connections
            .iter_mut()
            .map(process_windows)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![ProcessWindows {
            pid: connections[0].endpoint.pid,
            windows: Vec::new(),
        }]
    };
    let (index, window_id) = choose_process(&processes, selector)?;
    if let (Some(id), Some(object)) = (window_id, params.as_object_mut()) {
        object.insert("window".to_owned(), json!(id));
    }
    Ok(connections[index].client.call(method, Some(params))?)
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, DesktopCliError> {
    serde_json::from_value(value)
        .map_err(|err| DesktopCliError::Failed(format!("bad reply: {err}")))
}

fn list_windows(paths: &RuntimePaths) -> Result<Value, DesktopCliError> {
    let mut all = Vec::new();
    for mut connection in connect_all(paths)? {
        match connection.client.call(desktop_method::WINDOWS, None) {
            Ok(value) => all.extend(decode::<DesktopWindowsResult>(value)?.windows),
            Err(DesktopClientError::Remote(err)) if err.code == desktop_error_code::NO_WINDOW => {}
            Err(err) => return Err(err.into()),
        }
    }
    if all.is_empty() {
        return Err(DesktopCliError::NoWindow(
            "Wells.app is running but no window is open".to_owned(),
        ));
    }
    Ok(json!({ "windows": all }))
}

fn run_screenshot(
    paths: &RuntimePaths,
    path: &Path,
    redact: bool,
    target: &TargetArgs,
) -> Result<Value, DesktopCliError> {
    crate::desktop_capture::validate_destination(path).map_err(DesktopCliError::Usage)?;
    let value = call_target(
        paths,
        target.window.as_deref(),
        desktop_method::CAPTURE,
        json!({ "redact": redact }),
    )?;
    let capture: DesktopCaptureResult = decode(value)?;
    let report = save_screenshot(&capture, path, redact, run_screencapture)
        .map_err(DesktopCliError::Failed)?;
    Ok(json!({
        "path": report.path,
        "window": capture.window,
        "width": report.width,
        "height": report.height,
        "redacted": redact,
        "redacted_regions": report.redacted_regions,
    }))
}

fn local_diagnostics(paths: &RuntimePaths) -> Value {
    let endpoints = scan_desktop_endpoints(&paths.socket_path, is_process_alive);
    let endpoints = match endpoints {
        Ok(list) => json!(
            list.iter()
                .map(|e| json!({"pid": e.pid, "path": e.path, "alive": e.alive}))
                .collect::<Vec<_>>()
        ),
        Err(err) => json!({"error": err.to_string()}),
    };
    json!({
        "daemon_socket": paths.socket_path,
        "daemon_socket_exists": paths.socket_path.exists(),
        "desktop_endpoints": endpoints,
    })
}

fn execute(paths: &RuntimePaths, command: &DesktopCommand) -> Result<Value, DesktopCliError> {
    match command {
        DesktopCommand::Windows { .. } => list_windows(paths),
        DesktopCommand::State { target } => call_target(
            paths,
            target.window.as_deref(),
            desktop_method::STATE,
            json!({}),
        ),
        DesktopCommand::Actions { target, .. } => call_target(
            paths,
            target.window.as_deref(),
            desktop_method::ACTIONS,
            json!({}),
        ),
        DesktopCommand::Run {
            action_id,
            params,
            target,
        } => {
            let params = parse_param_pairs(params).map_err(DesktopCliError::Usage)?;
            call_target(
                paths,
                target.window.as_deref(),
                desktop_method::RUN_ACTION,
                json!({ "action_id": action_id, "params": params }),
            )
        }
        DesktopCommand::Screenshot {
            path,
            redact,
            target,
        } => run_screenshot(paths, path, *redact, target),
        DesktopCommand::Diagnose { target } => {
            let app = call_target(
                paths,
                target.window.as_deref(),
                desktop_method::DIAGNOSTICS,
                json!({}),
            )?;
            Ok(json!({ "local": local_diagnostics(paths), "app": app }))
        }
    }
}

fn json_requested(command: &DesktopCommand) -> bool {
    match command {
        DesktopCommand::Windows { json } => *json,
        DesktopCommand::State { target }
        | DesktopCommand::Actions { target, .. }
        | DesktopCommand::Run { target, .. }
        | DesktopCommand::Screenshot { target, .. }
        | DesktopCommand::Diagnose { target } => target.json,
    }
}

fn render(command: &DesktopCommand, value: Value) -> Result<String, DesktopCliError> {
    Ok(match command {
        DesktopCommand::Windows { .. } => {
            output::windows(&decode::<Vec<_>>(value["windows"].clone())?)
        }
        DesktopCommand::State { .. } => output::selection(&decode::<DesktopSelection>(value)?),
        DesktopCommand::Actions { available, .. } => {
            output::actions(&decode::<DesktopActionsResult>(value)?, *available)
        }
        DesktopCommand::Run { .. } => output::run_result(&decode::<DesktopRunActionResult>(value)?),
        DesktopCommand::Screenshot { .. } => output::screenshot(&value),
        DesktopCommand::Diagnose { .. } => output::diagnose(
            &value["local"],
            &decode::<DesktopDiagnosticsResult>(value["app"].clone())?,
        ),
    })
}

fn report_error(command: &DesktopCommand, paths: Option<&RuntimePaths>, err: &DesktopCliError) {
    if json_requested(command) {
        let mut payload = json!({"error": {"message": err.message(), "code": err.code()}});
        if let (DesktopCommand::Diagnose { .. }, Some(paths)) = (command, paths) {
            payload["local"] = local_diagnostics(paths);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    } else if let (DesktopCommand::Diagnose { .. }, Some(paths)) = (command, paths) {
        print!("{}", output::local_diagnostics(&local_diagnostics(paths)));
    }
    eprintln!("error: {}", err.message());
}

/// Entry point for `wells desktop ...`.
pub fn run_desktop_command(socket_override: Option<PathBuf>, command: DesktopCommand) -> ExitCode {
    let paths = match RuntimePaths::resolve(socket_override.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            let err = DesktopCliError::Failed(format!("cannot resolve runtime paths: {err}"));
            report_error(&command, None, &err);
            return err.exit_code();
        }
    };
    let outcome = execute(&paths, &command).and_then(|value| {
        if json_requested(&command) {
            serde_json::to_string_pretty(&value)
                .map_err(|err| DesktopCliError::Failed(err.to_string()))
        } else {
            render(&command, value)
        }
    });
    match outcome {
        Ok(text) => {
            println!("{}", text.trim_end());
            ExitCode::SUCCESS
        }
        Err(err) => {
            report_error(&command, Some(&paths), &err);
            err.exit_code()
        }
    }
}

#[cfg(test)]
#[path = "desktop_tests.rs"]
mod tests;

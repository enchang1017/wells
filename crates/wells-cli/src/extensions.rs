use std::collections::BTreeSet;
use std::io::{self, BufRead, IsTerminal, Write};
use std::process::ExitCode;

use clap::Subcommand;
use serde_json::{Value, json};
use wells_core::RuntimePaths;
use wells_core::extensions::{
    ApprovalStore, ExtensionPaths, ExtensionView, PermissionKind, Permissions, installed_report,
    new_record, resolve_extensions_dir, short_hash,
};

pub const EXIT_CODE_NEEDS_CONFIRMATION: u8 = 2;

#[derive(Debug, Subcommand)]
pub enum ExtCommand {
    /// List installed extensions with their approval and runtime status.
    List {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the manifest, requested vs granted permissions, content hash, status and recent errors.
    Inspect {
        /// Extension folder name.
        name: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Approve the extension's current code and permissions; nothing runs until approved.
    Approve {
        /// Extension folder name.
        name: String,
        /// Withhold a requested permission (network, files, process, state); repeatable.
        #[arg(long = "without", value_name = "PERMISSION")]
        without: Vec<String>,
        /// Refuse unless the current content hash starts with this value (from `wells ext inspect`).
        #[arg(long, value_name = "HASH")]
        expect_hash: Option<String>,
        /// Confirm non-interactively after reviewing `wells ext inspect`.
        #[arg(long)]
        yes: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke approval; a running Wells app stops the extension within a second.
    Revoke {
        /// Extension folder name.
        name: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print the end of the extension's log (stderr and `log` messages).
    Logs {
        /// Extension folder name.
        name: String,
        /// Number of trailing lines to print.
        #[arg(long, default_value_t = 100)]
        lines: usize,
    },
}

struct CliError {
    message: String,
    code: u8,
}

impl CliError {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: 1,
        }
    }
}

fn json_requested(command: &ExtCommand) -> bool {
    match command {
        ExtCommand::List { json }
        | ExtCommand::Inspect { json, .. }
        | ExtCommand::Approve { json, .. }
        | ExtCommand::Revoke { json, .. } => *json,
        ExtCommand::Logs { .. } => false,
    }
}

pub fn run_ext_command(command: ExtCommand) -> ExitCode {
    let json = json_requested(&command);
    let outcome = resolve_paths().and_then(|paths| execute(&paths, command));
    match outcome {
        Ok(text) => {
            println!("{}", text.trim_end());
            ExitCode::SUCCESS
        }
        Err(err) => {
            if json {
                println!(
                    "{}",
                    json!({"error": {"message": err.message, "code": err.code}})
                );
            } else {
                eprintln!("error: {}", err.message);
            }
            ExitCode::from(err.code)
        }
    }
}

fn resolve_paths() -> Result<ExtensionPaths, CliError> {
    let runtime = RuntimePaths::resolve(None)
        .map_err(|err| CliError::failed(format!("cannot resolve runtime paths: {err}")))?;
    Ok(ExtensionPaths::new(
        resolve_extensions_dir(),
        &runtime.state_dir,
    ))
}

fn execute(paths: &ExtensionPaths, command: ExtCommand) -> Result<String, CliError> {
    match command {
        ExtCommand::List { json } => list(paths, json),
        ExtCommand::Inspect { name, json } => {
            let view = find(paths, &name)?;
            if json {
                return pretty(&inspect_json(paths, &view));
            }
            Ok(render_inspect(paths, &view))
        }
        ExtCommand::Approve {
            name,
            without,
            expect_hash,
            yes,
            json,
        } => approve(paths, &name, &without, expect_hash.as_deref(), yes, json),
        ExtCommand::Revoke { name, json } => revoke(paths, &name, json),
        ExtCommand::Logs { name, lines } => logs(paths, &name, lines),
    }
}

fn pretty(value: &Value) -> Result<String, CliError> {
    serde_json::to_string_pretty(value).map_err(|err| CliError::failed(err.to_string()))
}

fn find(paths: &ExtensionPaths, name: &str) -> Result<ExtensionView, CliError> {
    installed_report(paths)
        .views
        .into_iter()
        .find(|view| view.name == name)
        .ok_or_else(|| {
            let folder = paths
                .extensions_dir
                .as_ref()
                .map_or_else(|| "(none)".to_owned(), |d| d.display().to_string());
            CliError::failed(format!("extension `{name}` was not found in {folder}"))
        })
}

fn list(paths: &ExtensionPaths, json: bool) -> Result<String, CliError> {
    let report = installed_report(paths);
    if json {
        return pretty(&json!({
            "folder": paths.extensions_dir,
            "extensions": report.views,
            "scan_error": report.scan_error,
            "approvals_error": report.approvals_error,
        }));
    }
    let mut out = String::new();
    for warning in [&report.scan_error, &report.approvals_error]
        .into_iter()
        .flatten()
    {
        out.push_str(&format!("warning: {warning}\n"));
    }
    if report.views.is_empty() {
        out.push_str("No extensions installed.\n");
        return Ok(out);
    }
    out.push_str(&format!(
        "{:<20} {:<10} {:<18} {:<28} {}\n",
        "NAME", "VERSION", "STATUS", "GRANTED", "DETAIL"
    ));
    for view in &report.views {
        let version = view.manifest.as_ref().map_or("-", |m| m.version.as_str());
        let granted = view.granted.as_ref().map_or("-".to_owned(), summary);
        out.push_str(&format!(
            "{:<20} {:<10} {:<18} {:<28} {}\n",
            view.name,
            version,
            view.status.label(),
            granted,
            view.detail.clone().unwrap_or_default()
        ));
    }
    Ok(out)
}

fn summary(permissions: &Permissions) -> String {
    let mut parts = Vec::new();
    if permissions.network {
        parts.push("network");
    }
    if !permissions.files.is_empty() {
        parts.push("files");
    }
    if permissions.process {
        parts.push("process");
    }
    if !permissions.state.is_empty() {
        parts.push("state");
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join(",")
    }
}

fn inspect_json(paths: &ExtensionPaths, view: &ExtensionView) -> Value {
    json!({
        "extension": view,
        "panel_ids": panel_ids(view),
        "log_file": paths.log_file(&view.name),
        "data_dir": paths.data_dir(&view.name),
    })
}

fn panel_ids(view: &ExtensionView) -> Vec<String> {
    view.manifest.as_ref().map_or_else(Vec::new, |manifest| {
        manifest
            .panels
            .iter()
            .map(|panel| format!("ext:{}.{}", view.name, panel.id))
            .collect()
    })
}

fn render_inspect(paths: &ExtensionPaths, view: &ExtensionView) -> String {
    let mut out = format!("{} — {}\n", view.name, view.status.label());
    if let Some(detail) = &view.detail {
        out.push_str(&format!("detail:   {detail}\n"));
    }
    out.push_str(&format!("folder:   {}\n", view.dir.display()));
    if let Some(hash) = &view.hash {
        out.push_str(&format!("hash:     {hash}\n"));
    }
    if let Some(manifest) = &view.manifest {
        out.push_str(&render_manifest(view, manifest));
    }
    out.push_str(&render_permissions("requested", view.requested.as_ref()));
    out.push_str(&render_permissions("granted", view.granted.as_ref()));
    out.push_str(&render_runtime(view));
    out.push_str(&format!(
        "log:      {}\n",
        paths.log_file(&view.name).display()
    ));
    out
}

fn render_manifest(view: &ExtensionView, manifest: &wells_core::extensions::Manifest) -> String {
    let mut out = format!(
        "version:  {} (manifest v{})\n",
        manifest.version, manifest.source_version
    );
    if let Some(description) = &manifest.description {
        out.push_str(&format!("about:    {description}\n"));
    }
    out.push_str(&format!(
        "entry:    {} {}\n",
        manifest.entry.path,
        manifest.entry.args.join(" ")
    ));
    for (panel, id) in manifest.panels.iter().zip(panel_ids(view)) {
        let docks: Vec<_> = panel
            .docks
            .iter()
            .map(|d| format!("{d:?}").to_lowercase())
            .collect();
        out.push_str(&format!(
            "panel:    {id} “{}” [{}]\n",
            panel.title,
            docks.join(", ")
        ));
    }
    for action in &manifest.actions {
        out.push_str(&format!("action:   {} “{}”\n", action.id, action.title));
    }
    out
}

fn render_permissions(label: &str, permissions: Option<&Permissions>) -> String {
    match permissions {
        None => format!("{label} permissions: none (not approved)\n"),
        Some(permissions) => {
            let mut out = format!("{label} permissions:\n");
            for line in permissions.describe() {
                out.push_str(&format!("  {line}\n"));
            }
            out
        }
    }
}

fn render_runtime(view: &ExtensionView) -> String {
    let Some(runtime) = &view.runtime else {
        return "runtime:  not running in an open Wells app\n".to_owned();
    };
    let mut out = format!(
        "runtime:  {:?} pid={} restarts={} received={} dropped={}\n",
        runtime.phase,
        runtime.pid.map_or("-".to_owned(), |p| p.to_string()),
        runtime.restarts,
        runtime.received_messages,
        runtime.dropped_messages
    );
    for error in &runtime.recent_errors {
        out.push_str(&format!("  error: {error}\n"));
    }
    out
}

fn parse_withheld(without: &[String]) -> Result<BTreeSet<PermissionKind>, CliError> {
    without
        .iter()
        .map(|raw| PermissionKind::parse(raw).map_err(CliError::failed))
        .collect()
}

fn approve(
    paths: &ExtensionPaths,
    name: &str,
    without: &[String],
    expect_hash: Option<&str>,
    yes: bool,
    json: bool,
) -> Result<String, CliError> {
    let withheld = parse_withheld(without)?;
    let view = find(paths, name)?;
    let (Some(manifest), Some(hash)) = (view.manifest.as_ref(), view.hash.as_deref()) else {
        return Err(CliError::failed(format!(
            "{name} cannot be approved: {}",
            view.detail.clone().unwrap_or_default()
        )));
    };
    if let Some(expected) = expect_hash {
        let bare = |h: &str| h.trim_start_matches("sha256:").to_owned();
        if expected.trim().is_empty() || !bare(hash).starts_with(&bare(expected)) {
            return Err(CliError::failed(format!(
                "content hash is {hash}, not {expected}; review the extension again"
            )));
        }
    }
    let record = new_record(manifest, hash, &withheld);
    let review = approval_review(&view, &record.granted, hash);
    if !yes {
        confirm(&review, json)?;
    }
    ApprovalStore::new(paths.approvals_file())
        .approve(name, record.clone())
        .map_err(CliError::failed)?;
    if json {
        return pretty(&json!({"approved": name, "record": record}));
    }
    Ok(format!("{review}Approved {name} ({}).\n", short_hash(hash)))
}

fn approval_review(view: &ExtensionView, granted: &Permissions, hash: &str) -> String {
    let mut out = format!("Extension {} — {}\n", view.name, view.dir.display());
    out.push_str(&format!("hash: {hash}\n"));
    out.push_str(&render_permissions("requested", view.requested.as_ref()));
    out.push_str(&render_permissions("granting", Some(granted)));
    out
}

fn confirm(review: &str, json: bool) -> Result<(), CliError> {
    let stdin = io::stdin();
    if json || !stdin.is_terminal() {
        return Err(CliError {
            message: "refusing to approve without confirmation; review `wells ext inspect` and pass --yes".to_owned(),
            code: EXIT_CODE_NEEDS_CONFIRMATION,
        });
    }
    print!("{review}Approve and allow this code to run? [y/N] ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    stdin
        .lock()
        .read_line(&mut answer)
        .map_err(|err| CliError::failed(format!("cannot read answer: {err}")))?;
    if matches!(answer.trim(), "y" | "Y" | "yes") {
        Ok(())
    } else {
        Err(CliError {
            message: "approval cancelled".to_owned(),
            code: EXIT_CODE_NEEDS_CONFIRMATION,
        })
    }
}

fn revoke(paths: &ExtensionPaths, name: &str, json: bool) -> Result<String, CliError> {
    wells_core::extensions::validate_name(name).map_err(CliError::failed)?;
    let removed = ApprovalStore::new(paths.approvals_file())
        .revoke(name)
        .map_err(CliError::failed)?;
    if json {
        return pretty(&json!({"revoked": name, "was_approved": removed}));
    }
    Ok(if removed {
        format!("Revoked {name}; a running Wells app stops it within a second.")
    } else {
        format!("{name} was not approved.")
    })
}

fn logs(paths: &ExtensionPaths, name: &str, lines: usize) -> Result<String, CliError> {
    wells_core::extensions::validate_name(name).map_err(CliError::failed)?;
    let path = paths.log_file(name);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(format!("No log yet at {}.", path.display()));
        }
        Err(err) => {
            return Err(CliError::failed(format!(
                "cannot read {}: {err}",
                path.display()
            )));
        }
    };
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..].join("\n"))
}

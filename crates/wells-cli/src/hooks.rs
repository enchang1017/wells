use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::ValueEnum;
use serde_json::{Map, Value, json};
use wells_core::{DaemonClient, RuntimePaths};
use wells_protocol::{
    AgentState, SessionRemoveParams, SessionSendParams, SessionSpawnParams, SessionWaitParams,
    WaitCondition,
};

/// Default `wells` executable name embedded in generated hook commands when `--wells-bin` is omitted.
pub const DEFAULT_WELLS_BIN: &str = "wells";

/// Claude Code hook events installed by `wells hooks install claude`.
const CLAUDE_HOOK_EVENTS: [(&str, &str); 3] = [
    ("PreToolUse", "report --state working --app claude"),
    (
        "Notification",
        "report --state blocked --app claude --message \"Needs attention\"",
    ),
    ("Stop", "report --state done --app claude"),
];

const HOOKS_TEST_MESSAGE: &str = "hooks-self-test";
const HOOKS_TEST_WAIT_TIMEOUT_MS: u64 = 4_000;
const HOOKS_TEST_CHILD_TIMEOUT: Duration = Duration::from_secs(4);

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Supported AI coding agent hook presets (extensible for future agents such as Codex).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AgentPreset {
    /// Claude Code (`~/.claude/settings.json` hooks).
    Claude,
}

impl AgentPreset {
    /// Canonical lowercase name for this preset.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
        }
    }

    /// Resolves the default settings file path for this agent preset.
    pub fn default_settings_path(self) -> Result<PathBuf, String> {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                "cannot resolve default settings path because $HOME is unset; pass --settings-path"
                    .to_owned()
            })?;
        Ok(match self {
            Self::Claude => home.join(".claude").join("settings.json"),
        })
    }
}

/// Summary of what [`merge_claude_settings`] changed across Claude hook events.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MergeReport {
    /// Hook events where a new `wells` hook entry was appended.
    pub added: Vec<String>,
    /// Hook events where an existing `wells`-managed hook command was updated in place.
    pub updated: Vec<String>,
    /// Hook events where the exact `wells` hook command was already present.
    pub unchanged: Vec<String>,
}

impl MergeReport {
    /// Returns `true` if any hook event was added or updated.
    pub fn changed(&self) -> bool {
        !self.added.is_empty() || !self.updated.is_empty()
    }
}

/// Result of [`install_claude_hooks`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub settings_path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub dry_run: bool,
    pub report: MergeReport,
    pub merged: Value,
}

/// Result of an individual check inside `wells hooks test`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfCheckItem {
    pub ok: bool,
    pub detail: String,
}

/// Quotes a binary path for POSIX `/bin/sh` if it contains characters outside the safe unquoted set.
pub fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@')
        })
    {
        return arg.to_owned();
    }
    let escaped = arg.replace('\'', "'\\''");
    format!("'{escaped}'")
}

/// Builds a single guarded POSIX shell command for a Claude Code hook invoking `wells report`.
///
/// Outside a `wells` session (`$WELLS_SESSION_ID` unset/empty), the command is a zero-exit no-op.
pub fn build_claude_hook_command(wells_bin: &str, report_args: &str) -> String {
    let quoted_bin = shell_quote(wells_bin);
    format!("[ -n \"${{WELLS_SESSION_ID:-}}\" ] && {quoted_bin} {report_args} || true")
}

/// Returns the standalone Claude Code `settings.json` snippet containing `wells` hooks.
pub fn claude_hooks_config(wells_bin: &str) -> Result<Value, String> {
    let trimmed = validate_wells_bin(wells_bin)?;
    let mut hooks_map = Map::new();
    for (event_name, report_args) in CLAUDE_HOOK_EVENTS {
        let cmd = build_claude_hook_command(trimmed, report_args);
        hooks_map.insert(
            event_name.to_owned(),
            Value::Array(vec![claude_matcher_entry(&cmd)]),
        );
    }
    Ok(json!({ "hooks": hooks_map }))
}

/// Computes the backup path (`<settings_path>.wells.bak`) for an existing settings file.
pub fn backup_path_for(settings_path: &Path) -> PathBuf {
    let mut os = settings_path.as_os_str().to_os_string();
    os.push(".wells.bak");
    PathBuf::from(os)
}

/// Returns `true` if a hook command string was installed/managed by `wells`.
pub fn is_wells_managed_command(cmd: &str) -> bool {
    if !cmd.contains("report") {
        return false;
    }
    if cmd.contains("WELLS_SESSION_ID") && cmd.contains(" report --state ") {
        return true;
    }

    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    for pair in tokens.windows(2) {
        let bin = pair[0].trim_matches(|c| c == '\'' || c == '"');
        let base = bin.rsplit('/').next().unwrap_or(bin);
        if base == "wells" && pair[1] == "report" {
            return true;
        }
    }
    false
}

/// Pure, idempotent JSON merge of `wells` hooks into an existing Claude Code `settings.json`.
///
/// - `None` or whitespace-only input starts from an empty JSON object `{}`.
/// - Preserves all unrelated top-level keys and unrelated user hooks under any event.
/// - Updates existing `wells`-managed hook commands in place (zero duplicates on repeat runs).
/// - Rejects malformed JSON or non-object roots without mutating anything.
pub fn merge_claude_settings(
    existing: Option<&str>,
    wells_bin: &str,
) -> Result<(Value, MergeReport), String> {
    let wells_bin = validate_wells_bin(wells_bin)?;

    let mut root_map = match existing {
        None => Map::new(),
        Some(raw) if raw.trim().is_empty() => Map::new(),
        Some(raw) => {
            let parsed: Value = serde_json::from_str(raw)
                .map_err(|err| format!("existing settings JSON is malformed: {err}"))?;
            match parsed {
                Value::Object(map) => map,
                _ => {
                    return Err(
                        "existing settings JSON root must be a JSON object ({ ... })".to_owned(),
                    );
                }
            }
        }
    };

    if !root_map.contains_key("hooks") || root_map.get("hooks").is_some_and(Value::is_null) {
        root_map.insert("hooks".to_owned(), Value::Object(Map::new()));
    }
    let hooks_map = root_map
        .get_mut("hooks")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "existing settings \"hooks\" field must be a JSON object".to_owned())?;

    let mut report = MergeReport::default();

    for (event_name, report_args) in CLAUDE_HOOK_EVENTS {
        let desired_cmd = build_claude_hook_command(wells_bin, report_args);

        if !hooks_map.contains_key(event_name)
            || hooks_map.get(event_name).is_some_and(Value::is_null)
        {
            hooks_map.insert(
                event_name.to_owned(),
                Value::Array(vec![claude_matcher_entry(&desired_cmd)]),
            );
            report.added.push(event_name.to_owned());
            continue;
        }

        let entries = hooks_map
            .get_mut(event_name)
            .and_then(Value::as_array_mut)
            .ok_or_else(|| {
                format!("existing settings \"hooks.{event_name}\" field must be a JSON array")
            })?;

        match upsert_wells_hook_in_entries(entries, &desired_cmd) {
            UpsertStatus::Added => report.added.push(event_name.to_owned()),
            UpsertStatus::Updated => report.updated.push(event_name.to_owned()),
            UpsertStatus::Unchanged => report.unchanged.push(event_name.to_owned()),
        }
    }

    Ok((Value::Object(root_map), report))
}

/// Installs Claude Code hooks into `settings_path` using atomic rename + `.wells.bak` backup.
pub fn install_claude_hooks(
    settings_path: &Path,
    wells_bin: &str,
    dry_run: bool,
) -> Result<InstallOutcome, String> {
    let existing = match fs::read_to_string(settings_path) {
        Ok(content) => Some(content),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => {
            return Err(format!(
                "failed to read settings file {}: {err}",
                settings_path.display()
            ));
        }
    };

    let (merged, report) = merge_claude_settings(existing.as_deref(), wells_bin)?;

    if dry_run {
        return Ok(InstallOutcome {
            settings_path: settings_path.to_path_buf(),
            backup_path: None,
            dry_run: true,
            report,
            merged,
        });
    }

    // If the file already exists and nothing changed, keep both the settings file and any
    // pre-existing `.wells.bak` untouched for true idempotency.
    if existing.is_some() && !report.changed() {
        return Ok(InstallOutcome {
            settings_path: settings_path.to_path_buf(),
            backup_path: None,
            dry_run: false,
            report,
            merged,
        });
    }

    if let Some(parent) = settings_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "failed to create settings directory {}: {err}",
                parent.display()
            )
        })?;
    }

    let backup_path = if existing.is_some() {
        let bak = backup_path_for(settings_path);
        fs::copy(settings_path, &bak)
            .map_err(|err| format!("failed to write backup file {}: {err}", bak.display()))?;
        Some(bak)
    } else {
        None
    };

    let mut rendered = serde_json::to_string_pretty(&merged)
        .map_err(|err| format!("failed to serialize merged settings JSON: {err}"))?;
    rendered.push('\n');

    write_file_atomically(settings_path, rendered.as_bytes())?;

    Ok(InstallOutcome {
        settings_path: settings_path.to_path_buf(),
        backup_path,
        dry_run: false,
        report,
        merged,
    })
}

/// CLI handler for `wells hooks print <AGENT>`.
pub fn handle_hooks_print(agent: AgentPreset, wells_bin: Option<String>) -> ExitCode {
    let bin = wells_bin.as_deref().unwrap_or(DEFAULT_WELLS_BIN);
    let config = match agent {
        AgentPreset::Claude => claude_hooks_config(bin),
    };
    match config {
        Ok(value) => {
            let rendered = serde_json::to_string_pretty(&value)
                .expect("hook configuration JSON serialization must succeed");
            println!("{rendered}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// CLI handler for `wells hooks install <AGENT>`.
pub fn handle_hooks_install(
    agent: AgentPreset,
    settings_path: Option<PathBuf>,
    wells_bin: Option<String>,
    dry_run: bool,
    as_json: bool,
) -> ExitCode {
    let target_path = match settings_path {
        Some(path) => path,
        None => match agent.default_settings_path() {
            Ok(path) => path,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        },
    };
    let bin = wells_bin.as_deref().unwrap_or(DEFAULT_WELLS_BIN);

    let outcome = match agent {
        AgentPreset::Claude => install_claude_hooks(&target_path, bin, dry_run),
    };

    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        let mut payload = json!({
            "agent": agent.as_str(),
            "settings_path": outcome.settings_path.to_string_lossy(),
            "backup_path": outcome.backup_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "dry_run": outcome.dry_run,
            "changed": outcome.report.changed(),
            "added": outcome.report.added,
            "updated": outcome.report.updated,
            "unchanged": outcome.report.unchanged,
        });
        if outcome.dry_run
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("settings".to_owned(), outcome.merged);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("install JSON serialization")
        );
    } else if outcome.dry_run {
        println!(
            "Dry run: {} (added={}, updated={}, unchanged={})",
            outcome.settings_path.display(),
            outcome.report.added.len(),
            outcome.report.updated.len(),
            outcome.report.unchanged.len(),
        );
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome.merged).expect("merged settings serialization")
        );
    } else if outcome.report.changed() {
        println!(
            "Installed {} hooks into {} (added={}, updated={}, unchanged={})",
            agent.as_str(),
            outcome.settings_path.display(),
            outcome.report.added.len(),
            outcome.report.updated.len(),
            outcome.report.unchanged.len(),
        );
        if let Some(bak) = &outcome.backup_path {
            println!("Backup written to {}", bak.display());
        }
    } else {
        println!(
            "{} hooks are already up to date in {}.",
            agent.as_str(),
            outcome.settings_path.display()
        );
    }

    ExitCode::SUCCESS
}

/// CLI handler for `wells hooks test`.
///
/// Spawns a short-lived background session via the live daemon, verifies both native PTY OSC 7501
/// reporting (`working` -> `blocked`) and detached no-TTY `wells report` execution (`done`),
/// then force-removes its temporary session.
pub async fn handle_hooks_test(paths: RuntimePaths, as_json: bool) -> ExitCode {
    let exe_path = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("error: failed to locate current `wells` executable: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let session_name = format!("wells-hooks-test-{}-{nonce}", std::process::id());

    // Emit ST `working`, wait for a newline from client (eliminating race), emit BEL `blocked`,
    // then wait again while the detached no-TTY hook check runs.
    let shell_script = r#"printf '\033]7501;state=working;app=claude;message=osc-working\033\\'; read _ || exit 0; printf '\033]7501;state=blocked;app=claude;message=osc-blocked\007'; read _ || exit 0"#;

    let spawned = match client
        .session_spawn(&SessionSpawnParams {
            name: Some(session_name),
            command: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                shell_script.to_owned(),
            ],
            cwd: None,
            env: BTreeMap::new(),
            cols: None,
            rows: None,
            ..Default::default()
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: failed to spawn hooks self-test session: {err}");
            return ExitCode::FAILURE;
        }
    };
    let session_id = spawned.session.id.as_str().to_owned();

    // Check 1: Native OSC 7501 transitions (working -> blocked) inside PTY.
    let osc7501 = run_osc7501_check(&mut client, &session_id).await;

    // Check 2: Detached no-TTY `wells report --state done --app claude --message "hooks-self-test"`.
    let detached_hook =
        run_detached_hook_check(&mut client, &exe_path, &paths.socket_path, &session_id).await;

    // Always clean up the temporary session regardless of check results.
    let cleanup_result = client
        .session_remove(&SessionRemoveParams {
            target: session_id.clone(),
            force: true,
        })
        .await;
    let (cleaned_up, cleanup_error) = match cleanup_result {
        Ok(res) => (res.removed, None),
        Err(err) => (false, Some(err.to_string())),
    };

    let all_ok = osc7501.ok && detached_hook.ok && cleaned_up;

    if as_json {
        let payload = json!({
            "ok": all_ok,
            "session_id": session_id,
            "cleaned_up": cleaned_up,
            "cleanup_error": cleanup_error,
            "checks": {
                "osc7501": {
                    "ok": osc7501.ok,
                    "detail": osc7501.detail,
                },
                "detached_hook": {
                    "ok": detached_hook.ok,
                    "detail": detached_hook.detail,
                },
            },
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("hooks test JSON serialization")
        );
    } else {
        println!(
            "[{}] osc7501: {}",
            if osc7501.ok { "PASS" } else { "FAIL" },
            osc7501.detail
        );
        println!(
            "[{}] detached_hook: {}",
            if detached_hook.ok { "PASS" } else { "FAIL" },
            detached_hook.detail
        );
        if let Some(err) = &cleanup_error {
            eprintln!("[FAIL] cleanup: failed to remove session {session_id}: {err}");
        }
        if all_ok {
            println!("All hook self-checks passed.");
        } else {
            eprintln!("One or more hook self-checks failed.");
        }
    }

    if all_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn run_osc7501_check(client: &mut DaemonClient, session_id: &str) -> SelfCheckItem {
    let working = match client
        .session_wait(&SessionWaitParams {
            target: session_id.to_owned(),
            states: vec![WaitCondition::Working],
            timeout_ms: Some(HOOKS_TEST_WAIT_TIMEOUT_MS),
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            return SelfCheckItem {
                ok: false,
                detail: format!("failed waiting for OSC 7501 working state: {err}"),
            };
        }
    };

    if working.session.status.state != AgentState::Working
        || working.session.status.app.as_deref() != Some("claude")
    {
        return SelfCheckItem {
            ok: false,
            detail: format!(
                "unexpected OSC 7501 working status: state={}, app={:?}",
                working.session.status.state, working.session.status.app
            ),
        };
    }

    if let Err(err) = client
        .session_send(&SessionSendParams {
            target: session_id.to_owned(),
            text: Some("next".to_owned()),
            no_enter: false,
            keys: Vec::new(),
        })
        .await
    {
        return SelfCheckItem {
            ok: false,
            detail: format!("failed to advance OSC 7501 test script: {err}"),
        };
    }

    let blocked = match client
        .session_wait(&SessionWaitParams {
            target: session_id.to_owned(),
            states: vec![WaitCondition::Blocked],
            timeout_ms: Some(HOOKS_TEST_WAIT_TIMEOUT_MS),
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            return SelfCheckItem {
                ok: false,
                detail: format!("failed waiting for OSC 7501 blocked state: {err}"),
            };
        }
    };

    if blocked.session.status.state != AgentState::Blocked
        || blocked.session.status.app.as_deref() != Some("claude")
    {
        return SelfCheckItem {
            ok: false,
            detail: format!(
                "unexpected OSC 7501 blocked status: state={}, app={:?}",
                blocked.session.status.state, blocked.session.status.app
            ),
        };
    }

    SelfCheckItem {
        ok: true,
        detail: "verified PTY OSC 7501 working -> blocked transitions (ST & BEL)".to_owned(),
    }
}

async fn run_detached_hook_check(
    client: &mut DaemonClient,
    exe_path: &Path,
    socket_path: &Path,
    session_id: &str,
) -> SelfCheckItem {
    let mut cmd = tokio::process::Command::new(exe_path);
    cmd.args([
        "--no-autostart",
        "report",
        "--state",
        "done",
        "--app",
        "claude",
        "--message",
        HOOKS_TEST_MESSAGE,
    ])
    .env("WELLS_SESSION_ID", session_id)
    .env("WELLS_SOCKET", socket_path)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let output = match tokio::time::timeout(HOOKS_TEST_CHILD_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            return SelfCheckItem {
                ok: false,
                detail: format!("failed to spawn detached `wells report`: {err}"),
            };
        }
        Err(_) => {
            return SelfCheckItem {
                ok: false,
                detail: "detached `wells report` timed out".to_owned(),
            };
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return SelfCheckItem {
            ok: false,
            detail: format!(
                "detached `wells report` exited with {}: {}",
                output.status,
                stderr.trim()
            ),
        };
    }

    let current = match client
        .session_wait(&SessionWaitParams {
            target: session_id.to_owned(),
            states: vec![WaitCondition::Done],
            timeout_ms: Some(HOOKS_TEST_WAIT_TIMEOUT_MS),
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            return SelfCheckItem {
                ok: false,
                detail: format!("failed waiting for detached hook done state: {err}"),
            };
        }
    };

    if current.session.status.state != AgentState::Done
        || current.session.status.app.as_deref() != Some("claude")
        || current.session.status.message.as_deref() != Some(HOOKS_TEST_MESSAGE)
    {
        return SelfCheckItem {
            ok: false,
            detail: format!(
                "unexpected status after detached hook: state={}, app={:?}, message={:?}",
                current.session.status.state,
                current.session.status.app,
                current.session.status.message
            ),
        };
    }

    SelfCheckItem {
        ok: true,
        detail: format!(
            "verified detached no-TTY `wells report` -> done (app=claude, message={HOOKS_TEST_MESSAGE})"
        ),
    }
}

fn validate_wells_bin(wells_bin: &str) -> Result<&str, String> {
    let trimmed = wells_bin.trim();
    if trimmed.is_empty() {
        return Err("wells binary path must not be empty".to_owned());
    }
    Ok(trimmed)
}

fn claude_matcher_entry(command: &str) -> Value {
    json!({
        "matcher": "",
        "hooks": [
            {
                "type": "command",
                "command": command,
            }
        ]
    })
}

enum UpsertStatus {
    Added,
    Updated,
    Unchanged,
}

fn upsert_wells_hook_in_entries(entries: &mut Vec<Value>, desired_cmd: &str) -> UpsertStatus {
    for entry in entries.iter_mut() {
        let Some(entry_obj) = entry.as_object_mut() else {
            continue;
        };

        // Standard Claude Code matcher object: `{ "matcher": "...", "hooks": [ { "type": "command", "command": "..." } ] }`
        if let Some(inner_hooks) = entry_obj.get_mut("hooks").and_then(Value::as_array_mut) {
            for hook in inner_hooks.iter_mut() {
                if let Some(status) = try_update_hook_command(hook, desired_cmd) {
                    return status;
                }
            }
        }

        // Flat hook entry fallback: `{ "type": "command", "command": "..." }`
        if let Some(status) = try_update_hook_command(entry, desired_cmd) {
            return status;
        }
    }

    entries.push(claude_matcher_entry(desired_cmd));
    UpsertStatus::Added
}

fn try_update_hook_command(hook: &mut Value, desired_cmd: &str) -> Option<UpsertStatus> {
    let hook_obj = hook.as_object_mut()?;
    let existing_cmd = hook_obj.get("command").and_then(Value::as_str)?;
    if !is_wells_managed_command(existing_cmd) {
        return None;
    }
    if existing_cmd == desired_cmd {
        Some(UpsertStatus::Unchanged)
    } else {
        hook_obj.insert("command".to_owned(), Value::String(desired_cmd.to_owned()));
        Some(UpsertStatus::Updated)
    }
}

fn write_file_atomically(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("settings.json");

    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(
        ".{file_name}.wells-tmp-{}-{seq}-{nanos}",
        std::process::id()
    ));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temporary settings file {}: {err}",
            tmp_path.display()
        ));
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to atomically replace {}: {err}",
            target.display()
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "wells-hooks-unit-{label}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create unit test temp dir");
        dir
    }

    #[test]
    fn shell_quote_handles_plain_and_special_paths() {
        assert_eq!(shell_quote("wells"), "wells");
        assert_eq!(
            shell_quote("/opt/homebrew/bin/wells"),
            "/opt/homebrew/bin/wells"
        );
        assert_eq!(
            shell_quote("/Users/alice/My Apps/wells"),
            "'/Users/alice/My Apps/wells'"
        );
        assert_eq!(shell_quote("/tmp/a'b/wells"), "'/tmp/a'\\''b/wells'");
    }

    #[test]
    fn is_wells_managed_command_distinguishes_wells_and_user_hooks() {
        assert!(is_wells_managed_command(&build_claude_hook_command(
            "wells",
            "report --state working --app claude"
        )));
        assert!(is_wells_managed_command(&build_claude_hook_command(
            "/Users/alice/My Tools/wells",
            "report --state blocked --app claude --message \"Needs attention\""
        )));
        assert!(is_wells_managed_command("wells report --state done"));
        assert!(is_wells_managed_command(
            "/usr/local/bin/wells report --state working"
        ));

        assert!(!is_wells_managed_command("echo hello"));
        assert!(!is_wells_managed_command(
            "afplay /System/Library/Sounds/Ping.aiff"
        ));
        assert!(!is_wells_managed_command("my-tool --wells-mode"));
        assert!(!is_wells_managed_command(
            "notify-send \"claude report ready\""
        ));
    }

    #[test]
    fn claude_hooks_config_generates_expected_events_and_commands() {
        let cfg = claude_hooks_config("wells").expect("generate claude hooks config");
        let hooks = cfg["hooks"].as_object().expect("hooks object");
        assert_eq!(hooks.len(), 3);

        let pre = hooks["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .expect("PreToolUse command");
        assert!(pre.contains("WELLS_SESSION_ID"));
        assert!(pre.contains("wells report --state working --app claude"));

        let notif = hooks["Notification"][0]["hooks"][0]["command"]
            .as_str()
            .expect("Notification command");
        assert!(notif.contains("WELLS_SESSION_ID"));
        assert!(
            notif.contains(
                "wells report --state blocked --app claude --message \"Needs attention\""
            )
        );

        let stop = hooks["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .expect("Stop command");
        assert!(stop.contains("WELLS_SESSION_ID"));
        assert!(stop.contains("wells report --state done --app claude"));

        assert!(claude_hooks_config("   ").is_err());
    }

    #[test]
    fn merge_claude_settings_from_empty_or_none_creates_all_hooks() {
        for input in [None, Some(""), Some("   \n\t  ")] {
            let (merged, report) =
                merge_claude_settings(input, "wells").expect("merge into empty settings");
            assert!(report.changed());
            assert_eq!(report.added, vec!["PreToolUse", "Notification", "Stop"]);
            assert!(report.updated.is_empty());
            assert!(report.unchanged.is_empty());
            assert_eq!(merged["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
            assert_eq!(merged["hooks"]["Notification"].as_array().unwrap().len(), 1);
            assert_eq!(merged["hooks"]["Stop"].as_array().unwrap().len(), 1);
        }
    }

    #[test]
    fn merge_claude_settings_preserves_unrelated_keys_and_user_hooks() {
        let existing = r#"{
            "theme": "dark",
            "permissions": { "allow": ["Bash(git status)"] },
            "hooks": {
                "PreToolUse": [
                    {
                        "matcher": "Bash",
                        "hooks": [
                            { "type": "command", "command": "echo user-pre-tool" }
                        ]
                    }
                ],
                "PostToolUse": [
                    {
                        "matcher": "",
                        "hooks": [
                            { "type": "command", "command": "echo user-post-tool" }
                        ]
                    }
                ]
            }
        }"#;

        let (merged, report) =
            merge_claude_settings(Some(existing), "/custom/wells").expect("merge existing");
        assert!(report.changed());
        assert_eq!(report.added, vec!["PreToolUse", "Notification", "Stop"]);

        // Top-level keys untouched.
        assert_eq!(merged["theme"].as_str(), Some("dark"));
        assert_eq!(
            merged["permissions"]["allow"][0].as_str(),
            Some("Bash(git status)")
        );

        // Unrelated PostToolUse hook untouched.
        assert_eq!(
            merged["hooks"]["PostToolUse"][0]["hooks"][0]["command"].as_str(),
            Some("echo user-post-tool")
        );

        // Existing PreToolUse user hook preserved alongside appended wells hook.
        let pre = merged["hooks"]["PreToolUse"]
            .as_array()
            .expect("PreToolUse array");
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0]["matcher"].as_str(), Some("Bash"));
        assert_eq!(
            pre[0]["hooks"][0]["command"].as_str(),
            Some("echo user-pre-tool")
        );
        assert!(
            pre[1]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("/custom/wells report --state working --app claude")
        );
    }

    #[test]
    fn merge_claude_settings_is_idempotent_and_updates_bin_in_place() {
        let (first, r1) = merge_claude_settings(None, "wells").expect("first merge");
        assert!(r1.changed());
        assert_eq!(r1.added.len(), 3);

        let serialized = serde_json::to_string_pretty(&first).expect("serialize first");
        let (second, r2) = merge_claude_settings(Some(&serialized), "wells").expect("second merge");
        assert!(!r2.changed());
        assert!(r2.added.is_empty());
        assert!(r2.updated.is_empty());
        assert_eq!(r2.unchanged, vec!["PreToolUse", "Notification", "Stop"]);
        assert_eq!(first, second, "second merge must produce identical JSON");

        // Re-running with a different `--wells-bin` updates in place without duplicating entries.
        let (third, r3) = merge_claude_settings(Some(&serialized), "/opt/homebrew/bin/wells")
            .expect("third merge with new wells_bin");
        assert!(r3.changed());
        assert!(r3.added.is_empty());
        assert_eq!(r3.updated, vec!["PreToolUse", "Notification", "Stop"]);
        for event in ["PreToolUse", "Notification", "Stop"] {
            let arr = third["hooks"][event].as_array().expect("event array");
            assert_eq!(
                arr.len(),
                1,
                "event {event} must not have duplicate entries"
            );
            assert!(
                arr[0]["hooks"][0]["command"]
                    .as_str()
                    .unwrap()
                    .contains("/opt/homebrew/bin/wells report")
            );
        }
    }

    #[test]
    fn merge_claude_settings_rejects_malformed_or_non_object_json() {
        let malformed = "{ not valid json";
        assert!(merge_claude_settings(Some(malformed), "wells").is_err());

        let array_root = r#"["not", "an", "object"]"#;
        assert!(merge_claude_settings(Some(array_root), "wells").is_err());

        let bad_hooks_type = r#"{"hooks": "not-an-object"}"#;
        assert!(merge_claude_settings(Some(bad_hooks_type), "wells").is_err());

        let bad_event_type = r#"{"hooks": {"PreToolUse": "not-an-array"}}"#;
        assert!(merge_claude_settings(Some(bad_event_type), "wells").is_err());
    }

    #[test]
    fn atomic_install_creates_parent_dirs_writes_valid_json_and_creates_backup() {
        let root = unique_temp_dir("atomic-install");
        let settings_path = root.join("nested").join("claude").join("settings.json");

        // 1. Dry-run on non-existent path creates nothing.
        let dry = install_claude_hooks(&settings_path, "wells", true).expect("dry run");
        assert!(dry.dry_run);
        assert!(dry.report.changed());
        assert!(!settings_path.exists());
        assert!(!backup_path_for(&settings_path).exists());

        // 2. First install creates nested directories & valid settings.json, no backup (file was new).
        let first = install_claude_hooks(&settings_path, "wells", false).expect("first install");
        assert!(!first.dry_run);
        assert!(first.report.changed());
        assert!(first.backup_path.is_none());
        assert!(settings_path.exists());
        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).expect("valid JSON");
        assert_eq!(parsed["hooks"]["Stop"].as_array().unwrap().len(), 1);

        // 3. Overwrite settings.json with user-only config, then install -> backup created with original content!
        let user_original = "{\n  \"theme\": \"solarized\"\n}\n";
        fs::write(&settings_path, user_original).expect("seed user settings");
        let second = install_claude_hooks(&settings_path, "/bin/wells", false)
            .expect("install over existing");
        let bak_path = second
            .backup_path
            .as_ref()
            .expect("backup path must be returned when overwriting");
        assert_eq!(bak_path, &backup_path_for(&settings_path));
        assert_eq!(
            fs::read_to_string(bak_path).expect("read backup"),
            user_original
        );

        // 4. Re-running with identical wells_bin is a true no-op and preserves original backup.
        let third = install_claude_hooks(&settings_path, "/bin/wells", false)
            .expect("idempotent reinstall");
        assert!(!third.report.changed());
        assert!(third.backup_path.is_none());
        assert_eq!(
            fs::read_to_string(bak_path).expect("original backup still intact"),
            user_original
        );

        let _ = fs::remove_dir_all(&root);
    }
}

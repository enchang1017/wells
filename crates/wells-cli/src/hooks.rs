use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, IsTerminal, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::ValueEnum;
use serde_json::{Map, Value, json};
use wells_core::activity::{
    ActivityKind, ActivityState, NativeActivity, activity_metadata, record_activity,
    validate_activity_session_id,
};
use wells_core::{DaemonClient, RuntimePaths};
use wells_protocol::{
    AgentState, SessionRemoveParams, SessionReportParams, SessionSendParams, SessionSpawnParams,
    SessionWaitParams, WaitCondition,
};

/// Default `wells` executable name embedded in generated hook commands when `--wells-bin` is omitted.
pub const DEFAULT_WELLS_BIN: &str = "wells";

/// Maximum bytes read from hook stdin JSON payloads (64 KiB) to guard against runaway inputs.
const MAX_HOOK_STDIN_BYTES: u64 = 64 * 1024;

/// Maximum UTF-8 characters preserved from an extracted stdin message or task summary.
const MAX_EXTRACTED_MESSAGE_CHARS: usize = 240;

const HOOK_SESSION_GUARD: &str = "[ -n \"${WELLS_SESSION_ID:-}\" ] && ";

/// Claude Code hook events installed by `wells hooks install claude`.
const CLAUDE_HOOK_EVENTS: [(&str, &str); 8] = [
    ("PreToolUse", "hooks ingest --state working --app claude"),
    (
        "Notification",
        "hooks ingest --state blocked --app claude --message \"Needs attention\"",
    ),
    ("Stop", "hooks ingest --state done --app claude"),
    ("SubagentStart", "hooks activity --event SubagentStart"),
    ("SubagentStop", "hooks activity --event SubagentStop"),
    ("TeammateIdle", "hooks activity --event TeammateIdle"),
    ("TaskCreated", "hooks activity --event TaskCreated"),
    ("TaskCompleted", "hooks activity --event TaskCompleted"),
];

/// Gemini CLI hook events installed by `wells hooks install gemini`.
const GEMINI_HOOK_EVENTS: [(&str, &str); 3] = [
    ("BeforeTool", "hooks ingest --state working --app gemini"),
    (
        "Notification",
        "hooks ingest --state blocked --app gemini --message \"Needs attention\"",
    ),
    ("AfterAgent", "hooks ingest --state done --app gemini"),
];

/// Antigravity (`agy`) hook events installed by `wells hooks install agy`.
const AGY_HOOK_EVENTS: [(&str, &str); 3] = [
    ("PreToolUse", "hooks ingest --state working --app agy"),
    (
        "Notification",
        "hooks ingest --state blocked --app agy --message \"Needs attention\"",
    ),
    ("Stop", "hooks ingest --state done --app agy"),
];

const HOOKS_TEST_MESSAGE: &str = "hooks-self-test";
const HOOKS_TEST_WAIT_TIMEOUT_MS: u64 = 4_000;
const HOOKS_TEST_CHILD_TIMEOUT: Duration = Duration::from_secs(4);

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Installation mechanism used by an [`AgentPreset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPresetKind {
    /// Atomically merges `hooks` entries into an agent's JSON settings file.
    SettingsJson,
    /// Writes a self-contained executable POSIX shell hook/wrapper script.
    WrapperScript,
}

impl HookPresetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SettingsJson => "settings_json",
            Self::WrapperScript => "wrapper_script",
        }
    }
}

/// Supported AI coding agent hook presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AgentPreset {
    /// Claude Code (`~/.claude/settings.json` hooks with stdin `session_id` forwarding).
    Claude,
    /// OpenAI Codex CLI (`~/.config/wells/hooks/codex-notify.sh` notify adapter).
    Codex,
    /// Google Gemini CLI (`~/.gemini/settings.json` hooks).
    Gemini,
    /// OpenCode CLI (`~/.config/wells/hooks/opencode-wrapper.sh` lifecycle wrapper).
    Opencode,
    /// Cursor Agent CLI (`~/.config/wells/hooks/cursor-wrapper.sh` lifecycle wrapper).
    Cursor,
    /// Antigravity (`~/.gemini/antigravity/settings.json` hooks).
    Agy,
}

impl AgentPreset {
    /// Canonical lowercase name for this preset.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Opencode => "opencode",
            Self::Cursor => "cursor",
            Self::Agy => "agy",
        }
    }

    /// Returns whether this preset merges a settings JSON file or installs a shell wrapper script.
    pub fn kind(self) -> HookPresetKind {
        match self {
            Self::Claude | Self::Gemini | Self::Agy => HookPresetKind::SettingsJson,
            Self::Codex | Self::Opencode | Self::Cursor => HookPresetKind::WrapperScript,
        }
    }

    /// Resolves the default settings or wrapper script path for this agent preset under `home`.
    pub fn default_settings_path_for_home(self, home: &Path) -> PathBuf {
        match self {
            Self::Claude => home.join(".claude").join("settings.json"),
            Self::Gemini => home.join(".gemini").join("settings.json"),
            Self::Agy => home
                .join(".gemini")
                .join("antigravity")
                .join("settings.json"),
            Self::Codex => home
                .join(".config")
                .join("wells")
                .join("hooks")
                .join("codex-notify.sh"),
            Self::Opencode => home
                .join(".config")
                .join("wells")
                .join("hooks")
                .join("opencode-wrapper.sh"),
            Self::Cursor => home
                .join(".config")
                .join("wells")
                .join("hooks")
                .join("cursor-wrapper.sh"),
        }
    }

    /// Resolves the default settings/wrapper file path for this agent preset from `$HOME`.
    pub fn default_settings_path(self) -> Result<PathBuf, String> {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                "cannot resolve default settings path because $HOME is unset; pass --settings-path"
                    .to_owned()
            })?;
        Ok(self.default_settings_path_for_home(&home))
    }

    /// Hook event definitions for JSON settings presets.
    fn json_hook_events(self) -> Option<&'static [(&'static str, &'static str)]> {
        match self {
            Self::Claude => Some(&CLAUDE_HOOK_EVENTS),
            Self::Gemini => Some(&GEMINI_HOOK_EVENTS),
            Self::Agy => Some(&AGY_HOOK_EVENTS),
            Self::Codex | Self::Opencode | Self::Cursor => None,
        }
    }
}

/// Summary of what [`merge_settings_hooks`] or [`install_wrapper_hook`] changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MergeReport {
    /// Hook events (or wrapper target) where a new `wells` entry was added.
    pub added: Vec<String>,
    /// Hook events (or wrapper target) where an existing `wells`-managed entry was updated in place.
    pub updated: Vec<String>,
    /// Hook events (or wrapper target) that were already identical.
    pub unchanged: Vec<String>,
}

impl MergeReport {
    /// Returns `true` if any hook event or wrapper script was added or updated.
    pub fn changed(&self) -> bool {
        !self.added.is_empty() || !self.updated.is_empty()
    }
}

/// Result of installing a hook preset (JSON settings merge or wrapper script).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub agent: AgentPreset,
    pub kind: HookPresetKind,
    pub settings_path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub dry_run: bool,
    pub report: MergeReport,
    pub merged: Option<Value>,
    pub script: Option<String>,
}

/// Structured fields extracted from an agent hook's optional stdin JSON payload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HookStdinPayload {
    pub session_hash: Option<String>,
    pub message: Option<String>,
    pub task_summary: Option<String>,
    is_claude_child: bool,
}

/// Claude sends the same event name in hook settings and the stdin payload.
#[derive(Debug, Clone, Copy, ValueEnum)]
#[value(rename_all = "PascalCase")]
pub enum ClaudeActivityEvent {
    SubagentStart,
    SubagentStop,
    TeammateIdle,
    TaskCreated,
    TaskCompleted,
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

/// Builds a single guarded POSIX shell command for a settings-JSON hook invoking `wells`.
///
/// Outside a `wells` session (`$WELLS_SESSION_ID` unset/empty), the command is a zero-exit no-op.
pub fn build_claude_hook_command(wells_bin: &str, report_args: &str) -> String {
    let quoted_bin = shell_quote(wells_bin);
    format!("{HOOK_SESSION_GUARD}{quoted_bin} {report_args} || true")
}

/// Returns the standalone `settings.json` snippet containing `wells` hooks for a JSON preset.
pub fn settings_hooks_config(agent: AgentPreset, wells_bin: &str) -> Result<Value, String> {
    let trimmed = validate_wells_bin(wells_bin)?;
    let events = agent.json_hook_events().ok_or_else(|| {
        format!(
            "preset `{}` uses a wrapper script rather than JSON settings hooks",
            agent.as_str()
        )
    })?;

    let mut hooks_map = Map::new();
    for (event_name, subcmd_args) in events {
        let cmd = build_claude_hook_command(trimmed, subcmd_args);
        hooks_map.insert(
            (*event_name).to_owned(),
            Value::Array(vec![claude_matcher_entry(&cmd)]),
        );
    }
    Ok(json!({ "hooks": hooks_map }))
}

/// Generates a ready-to-use POSIX shell hook/wrapper script for CLI-based presets
/// (`codex`, `opencode`, `cursor`).
pub fn wrapper_hook_script(
    agent: AgentPreset,
    wells_bin: &str,
    install_path: Option<&Path>,
) -> Result<String, String> {
    let trimmed = validate_wells_bin(wells_bin)?;
    let quoted_bin = shell_quote(trimmed);
    let display_path = install_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| match agent {
            AgentPreset::Codex => "~/.config/wells/hooks/codex-notify.sh".to_owned(),
            AgentPreset::Opencode => "~/.config/wells/hooks/opencode-wrapper.sh".to_owned(),
            AgentPreset::Cursor => "~/.config/wells/hooks/cursor-wrapper.sh".to_owned(),
            _ => String::new(),
        });

    match agent {
        AgentPreset::Codex => Ok(format!(
            "#!/bin/sh\n\
             # wells notify hook adapter for OpenAI Codex CLI\n\
             # Add to ~/.codex/config.toml:\n\
             #   notify = [\"{display_path}\"]\n\
             # Automatically extracts thread-id / session_id from Codex's JSON payload.\n\
             [ -n \"${{WELLS_SESSION_ID:-}}\" ] || exit 0\n\
             if [ \"$#\" -gt 0 ]; then\n\
               printf '%s' \"$1\" | {quoted_bin} hooks ingest --state done --app codex || true\n\
             else\n\
               {quoted_bin} hooks ingest --state done --app codex || true\n\
             fi\n"
        )),
        AgentPreset::Opencode => Ok(format!(
            "#!/bin/sh\n\
             # wells lifecycle wrapper for OpenCode CLI\n\
             # Usage: {display_path} [opencode args...]\n\
             # Or launch inside a team: wells team spawn <team> --agent opencode -- {display_path}\n\
             set -u\n\
             if [ -n \"${{WELLS_SESSION_ID:-}}\" ]; then\n\
               {quoted_bin} report --state working --app opencode || true\n\
             fi\n\
             \"${{WELLS_OPENCODE_BIN:-opencode}}\" \"$@\"\n\
             status=$?\n\
             if [ -n \"${{WELLS_SESSION_ID:-}}\" ]; then\n\
               if [ \"$status\" -eq 0 ]; then\n\
                 {quoted_bin} report --state done --app opencode || true\n\
               else\n\
                 {quoted_bin} report --state error --app opencode --message \"exited with code $status\" || true\n\
               fi\n\
             fi\n\
             exit \"$status\"\n"
        )),
        AgentPreset::Cursor => Ok(format!(
            "#!/bin/sh\n\
             # wells lifecycle wrapper for Cursor Agent CLI\n\
             # Usage: {display_path} [cursor-agent args...]\n\
             # Set WELLS_CURSOR_BIN if your binary is named `agent` instead of `cursor-agent`.\n\
             set -u\n\
             if [ -n \"${{WELLS_SESSION_ID:-}}\" ]; then\n\
               {quoted_bin} report --state working --app cursor || true\n\
             fi\n\
             \"${{WELLS_CURSOR_BIN:-cursor-agent}}\" \"$@\"\n\
             status=$?\n\
             if [ -n \"${{WELLS_SESSION_ID:-}}\" ]; then\n\
               if [ \"$status\" -eq 0 ]; then\n\
                 {quoted_bin} report --state done --app cursor || true\n\
               else\n\
                 {quoted_bin} report --state error --app cursor --message \"exited with code $status\" || true\n\
               fi\n\
             fi\n\
             exit \"$status\"\n"
        )),
        AgentPreset::Claude | AgentPreset::Gemini | AgentPreset::Agy => Err(format!(
            "preset `{}` uses JSON settings hooks rather than a wrapper script",
            agent.as_str()
        )),
    }
}

/// Renders the exact stdout representation for `wells hooks print <AGENT>`.
pub fn render_hooks_print(agent: AgentPreset, wells_bin: &str) -> Result<String, String> {
    match agent.kind() {
        HookPresetKind::SettingsJson => {
            let value = settings_hooks_config(agent, wells_bin)?;
            let mut rendered = serde_json::to_string_pretty(&value)
                .map_err(|err| format!("failed to serialize hook configuration JSON: {err}"))?;
            rendered.push('\n');
            Ok(rendered)
        }
        HookPresetKind::WrapperScript => wrapper_hook_script(agent, wells_bin, None),
    }
}

/// Computes the backup path (`<settings_path>.wells.bak`) for an existing settings or wrapper file.
pub fn backup_path_for(settings_path: &Path) -> PathBuf {
    let mut os = settings_path.as_os_str().to_os_string();
    os.push(".wells.bak");
    PathBuf::from(os)
}

/// Returns `true` if a hook command string was installed/managed by `wells`.
///
/// Recognizes generated hook commands and legacy `wells report` status hooks.
pub fn is_wells_managed_command(cmd: &str) -> bool {
    if is_generated_activity_hook(cmd)
        || (cmd.contains("WELLS_SESSION_ID")
            && (cmd.contains(" hooks ingest --state ") || cmd.contains(" report --state ")))
    {
        return true;
    }

    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    for idx in 0..tokens.len() {
        let bin = tokens[idx].trim_matches(|c| c == '\'' || c == '"');
        let base = bin.rsplit('/').next().unwrap_or(bin);
        if base != "wells" {
            continue;
        }
        if tokens.get(idx + 1).copied() == Some("report") {
            return true;
        }
        if tokens.get(idx + 1).copied() == Some("hooks")
            && tokens.get(idx + 2).copied() == Some("ingest")
        {
            return true;
        }
    }
    false
}

fn is_generated_activity_hook(command: &str) -> bool {
    command
        .strip_prefix(HOOK_SESSION_GUARD)
        .and_then(|body| body.strip_suffix(" || true"))
        .and_then(|body| body.rsplit_once(" hooks activity --event "))
        .is_some_and(|(bin, event)| {
            let unquoted = bin
                .strip_prefix('\'')
                .and_then(|value| value.strip_suffix('\''))
                .map(|value| value.replace("'\\''", "'"));
            let binary = unquoted.as_deref().unwrap_or(bin);
            !binary.is_empty()
                && shell_quote(binary) == bin
                && ClaudeActivityEvent::from_str(event, false).is_ok()
        })
}

/// Pure, idempotent JSON merge of `wells` hooks into an existing agent `settings.json`.
///
/// - `None` or whitespace-only input starts from an empty JSON object `{}`.
/// - Preserves all unrelated top-level keys and unrelated user hooks under any event.
/// - Updates existing `wells`-managed hook commands in place (zero duplicates on repeat runs).
/// - Rejects malformed JSON or non-object roots without mutating anything.
pub fn merge_settings_hooks(
    agent: AgentPreset,
    existing: Option<&str>,
    wells_bin: &str,
) -> Result<(Value, MergeReport), String> {
    let wells_bin = validate_wells_bin(wells_bin)?;
    let events = agent.json_hook_events().ok_or_else(|| {
        format!(
            "preset `{}` uses a wrapper script rather than JSON settings hooks",
            agent.as_str()
        )
    })?;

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

    for &(event_name, subcmd_args) in events {
        let desired_cmd = build_claude_hook_command(wells_bin, subcmd_args);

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

/// Installs hooks for any supported [`AgentPreset`] into `settings_path` atomically.
pub fn install_preset_hooks(
    agent: AgentPreset,
    settings_path: &Path,
    wells_bin: &str,
    dry_run: bool,
) -> Result<InstallOutcome, String> {
    match agent.kind() {
        HookPresetKind::SettingsJson => {
            install_settings_hooks(agent, settings_path, wells_bin, dry_run)
        }
        HookPresetKind::WrapperScript => {
            install_wrapper_hook(agent, settings_path, wells_bin, dry_run)
        }
    }
}

/// Installs JSON settings hooks (`claude`, `gemini`, `agy`) into `settings_path`
/// using atomic rename + `.wells.bak` backup.
pub fn install_settings_hooks(
    agent: AgentPreset,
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

    let (merged, report) = merge_settings_hooks(agent, existing.as_deref(), wells_bin)?;

    if dry_run {
        return Ok(InstallOutcome {
            agent,
            kind: HookPresetKind::SettingsJson,
            settings_path: settings_path.to_path_buf(),
            backup_path: None,
            dry_run: true,
            report,
            merged: Some(merged),
            script: None,
        });
    }

    // If the file already exists and nothing changed, keep both the settings file and any
    // pre-existing `.wells.bak` untouched for true idempotency.
    if existing.is_some() && !report.changed() {
        return Ok(InstallOutcome {
            agent,
            kind: HookPresetKind::SettingsJson,
            settings_path: settings_path.to_path_buf(),
            backup_path: None,
            dry_run: false,
            report,
            merged: Some(merged),
            script: None,
        });
    }

    ensure_parent_dir(settings_path)?;
    let backup_path = backup_if_existing(settings_path, existing.is_some())?;

    let mut rendered = serde_json::to_string_pretty(&merged)
        .map_err(|err| format!("failed to serialize merged settings JSON: {err}"))?;
    rendered.push('\n');

    write_file_atomically(settings_path, rendered.as_bytes())?;

    Ok(InstallOutcome {
        agent,
        kind: HookPresetKind::SettingsJson,
        settings_path: settings_path.to_path_buf(),
        backup_path,
        dry_run: false,
        report,
        merged: Some(merged),
        script: None,
    })
}

/// Installs a wrapper/notify shell script (`codex`, `opencode`, `cursor`) atomically with `0o755`.
pub fn install_wrapper_hook(
    agent: AgentPreset,
    target_path: &Path,
    wells_bin: &str,
    dry_run: bool,
) -> Result<InstallOutcome, String> {
    let script = wrapper_hook_script(agent, wells_bin, Some(target_path))?;
    let existing = match fs::read_to_string(target_path) {
        Ok(content) => Some(content),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => {
            return Err(format!(
                "failed to read hook script {}: {err}",
                target_path.display()
            ));
        }
    };

    let mut report = MergeReport::default();
    let label = agent.as_str().to_owned();
    match existing.as_deref() {
        None => report.added.push(label),
        Some(prev) if prev == script => report.unchanged.push(label),
        Some(_) => report.updated.push(label),
    }

    if dry_run || (existing.is_some() && !report.changed()) {
        return Ok(InstallOutcome {
            agent,
            kind: HookPresetKind::WrapperScript,
            settings_path: target_path.to_path_buf(),
            backup_path: None,
            dry_run,
            report,
            merged: None,
            script: Some(script),
        });
    }

    ensure_parent_dir(target_path)?;
    let backup_path = backup_if_existing(target_path, existing.is_some())?;
    write_file_atomically(target_path, script.as_bytes())?;

    #[cfg(unix)]
    {
        fs::set_permissions(target_path, fs::Permissions::from_mode(0o755)).map_err(|err| {
            format!(
                "failed to mark hook script executable {}: {err}",
                target_path.display()
            )
        })?;
    }

    Ok(InstallOutcome {
        agent,
        kind: HookPresetKind::WrapperScript,
        settings_path: target_path.to_path_buf(),
        backup_path,
        dry_run: false,
        report,
        merged: None,
        script: Some(script),
    })
}

/// Pure, panic-free parser that extracts session hash, status message, and optional task summary
/// from an agent hook's stdin JSON payload (Claude Code, Codex, Gemini, Antigravity, etc.).
///
/// Empty, non-UTF-8, malformed, or non-object payloads safely yield [`HookStdinPayload::default`].
pub fn parse_hook_stdin_payload(raw: &[u8]) -> HookStdinPayload {
    let Ok(text) = std::str::from_utf8(raw) else {
        return HookStdinPayload::default();
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return HookStdinPayload::default();
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) else {
        return HookStdinPayload::default();
    };

    let session_hash = extract_first_non_empty_string(
        &map,
        &[
            "session_id",
            "sessionId",
            "session-id",
            "conversation_id",
            "conversationId",
            "conversation-id",
            "thread_id",
            "threadId",
            "thread-id",
        ],
    )
    .or_else(|| {
        map.get("session")
            .and_then(Value::as_object)
            .and_then(|nested| extract_first_non_empty_string(nested, &["id", "session_id"]))
    });

    let message = extract_first_non_empty_string(
        &map,
        &[
            "message",
            "reason",
            "title",
            "last-assistant-message",
            "last_assistant_message",
        ],
    )
    .map(|s| truncate_chars(&s, MAX_EXTRACTED_MESSAGE_CHARS));

    let task_summary = extract_first_non_empty_string(&map, &["task_summary", "task"])
        .map(|s| truncate_chars(&s, MAX_EXTRACTED_MESSAGE_CHARS));
    let is_claude_child = extract_first_non_empty_string(&map, &["agent_id"]).is_some()
        || map
            .get("hook_event_name")
            .and_then(Value::as_str)
            .is_some_and(|event| ClaudeActivityEvent::from_str(event, false).is_ok());

    HookStdinPayload {
        session_hash,
        message,
        task_summary,
        is_claude_child,
    }
}

fn extract_first_non_empty_string(map: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(raw) = map.get(*key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

fn read_non_tty_stdin_bounded() -> Option<Vec<u8>> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Some(Vec::new());
    }
    let mut buf = Vec::new();
    let result = stdin
        .lock()
        .take(MAX_HOOK_STDIN_BYTES + 1)
        .read_to_end(&mut buf);
    (result.is_ok() && buf.len() as u64 <= MAX_HOOK_STDIN_BYTES).then_some(buf)
}

fn parse_claude_activity(
    raw: &[u8],
    event: ClaudeActivityEvent,
    observed_at_ms: u64,
) -> Option<NativeActivity> {
    let Value::Object(fields) = serde_json::from_slice(raw).ok()? else {
        return None;
    };
    if fields.get("hook_event_name")?.as_str()? != event.to_possible_value()?.get_name() {
        return None;
    }

    let (kind, state, id_field) = match event {
        ClaudeActivityEvent::SubagentStart => {
            (ActivityKind::Subagent, ActivityState::Running, "agent_id")
        }
        ClaudeActivityEvent::SubagentStop => {
            (ActivityKind::Subagent, ActivityState::Completed, "agent_id")
        }
        ClaudeActivityEvent::TeammateIdle => {
            (ActivityKind::Teammate, ActivityState::Idle, "teammate_name")
        }
        ClaudeActivityEvent::TaskCreated => (ActivityKind::Task, ActivityState::Created, "task_id"),
        ClaudeActivityEvent::TaskCompleted => {
            (ActivityKind::Task, ActivityState::Completed, "task_id")
        }
    };
    let metadata = |key| {
        fields
            .get(key)?
            .as_str()
            .and_then(activity_metadata)
            .map(str::to_owned)
    };
    Some(NativeActivity {
        kind,
        id: metadata(id_field)?,
        provider_session_id: metadata("session_id"),
        role: metadata("agent_type"),
        model: metadata("model"),
        state,
        started_at_ms: (state == ActivityState::Running).then_some(observed_at_ms),
        updated_at_ms: observed_at_ms,
    })
}

/// Reads an observation without autostarting the daemon or reporting a parent status.
pub fn handle_hooks_activity(socket: Option<PathBuf>, event: ClaudeActivityEvent) -> ExitCode {
    let Ok(session_id) = std::env::var("WELLS_SESSION_ID") else {
        return ExitCode::SUCCESS;
    };
    if validate_activity_session_id(&session_id).is_err() {
        return ExitCode::SUCCESS;
    }
    let Some(raw) = read_non_tty_stdin_bounded() else {
        return ExitCode::SUCCESS;
    };
    let Some(observation) = parse_claude_activity(&raw, event, wells_core::now_epoch_ms()) else {
        return ExitCode::SUCCESS;
    };
    let Ok(paths) = RuntimePaths::resolve(socket.as_deref()) else {
        return ExitCode::SUCCESS;
    };
    let result = record_activity_for_live_session(&paths, &session_id, observation);
    if let Err(err) = result {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn record_activity_for_live_session(
    paths: &RuntimePaths,
    session_id: &str,
    observation: NativeActivity,
) -> Result<(), wells_core::CoreError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let is_exact_live_session = runtime.block_on(async {
        let Ok(mut client) = DaemonClient::connect(&paths.socket_path).await else {
            return false;
        };
        client.session_get(session_id).await.is_ok_and(|result| {
            result.session.id.as_str() == session_id && result.session.process.is_running()
        })
    });
    if is_exact_live_session {
        record_activity(paths, session_id, observation)?;
    }
    Ok(())
}

/// CLI handler for `wells hooks ingest`.
///
/// Reads optional JSON from stdin (when stdin is not a TTY), extracts `session_id` /
/// `conversation_id` / `thread_id` and `message` if present, merges with CLI flags, and reports
/// the state update to the live `wells` daemon via `session.report`.
#[allow(clippy::too_many_arguments)]
pub async fn handle_hooks_ingest(
    paths: RuntimePaths,
    target: String,
    state: AgentState,
    app: Option<String>,
    default_message: Option<String>,
    explicit_session_hash: Option<String>,
    as_json: bool,
) -> ExitCode {
    let raw_stdin = read_non_tty_stdin_bounded();
    let parsed = parse_hook_stdin_payload(raw_stdin.as_deref().unwrap_or_default());
    // An incomplete Claude payload cannot establish whether this was the parent agent's hook.
    if app.as_deref() == Some("claude") && (raw_stdin.is_none() || parsed.is_claude_child) {
        return ExitCode::SUCCESS;
    }

    let session_hash = explicit_session_hash
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or(parsed.session_hash);
    let message = parsed.message.or(default_message);
    let task_summary = parsed.task_summary;

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .session_report(&SessionReportParams {
            target,
            state,
            app,
            message,
            session_hash,
            task_summary,
            choices: Vec::new(),
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("hooks ingest JSON serialization")
        );
    } else {
        println!(
            "reported {} for session {}",
            result.status.state, result.session_id
        );
    }
    ExitCode::SUCCESS
}

/// CLI handler for `wells hooks print <AGENT>`.
pub fn handle_hooks_print(agent: AgentPreset, wells_bin: Option<String>) -> ExitCode {
    let bin = wells_bin.as_deref().unwrap_or(DEFAULT_WELLS_BIN);
    match render_hooks_print(agent, bin) {
        Ok(rendered) => {
            print!("{rendered}");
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

    let outcome = match install_preset_hooks(agent, &target_path, bin, dry_run) {
        Ok(outcome) => outcome,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        let mut payload = json!({
            "agent": agent.as_str(),
            "kind": outcome.kind.as_str(),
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
            if let Some(merged) = outcome.merged {
                obj.insert("settings".to_owned(), merged);
            }
            if let Some(script) = outcome.script {
                obj.insert("script".to_owned(), Value::String(script));
            }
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
        if let Some(merged) = &outcome.merged {
            println!(
                "{}",
                serde_json::to_string_pretty(merged).expect("merged settings serialization")
            );
        } else if let Some(script) = &outcome.script {
            print!("{script}");
        }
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

fn ensure_parent_dir(target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "failed to create settings directory {}: {err}",
                parent.display()
            )
        })?;
    }
    Ok(())
}

fn backup_if_existing(target: &Path, existed: bool) -> Result<Option<PathBuf>, String> {
    if !existed {
        return Ok(None);
    }
    let bak = backup_path_for(target);
    fs::copy(target, &bak)
        .map_err(|err| format!("failed to write backup file {}: {err}", bak.display()))?;
    Ok(Some(bak))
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

        // Standard matcher object: `{ "matcher": "...", "hooks": [ { "type": "command", "command": "..." } ] }`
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
    let managed = if is_generated_activity_hook(desired_cmd) {
        is_generated_activity_hook(existing_cmd)
    } else {
        is_wells_managed_command(existing_cmd)
    };
    if !managed {
        return None;
    }
    if existing_cmd == desired_cmd {
        Some(UpsertStatus::Unchanged)
    } else {
        hook_obj.insert("command".to_owned(), Value::String(desired_cmd.to_owned()));
        Some(UpsertStatus::Updated)
    }
}

pub(crate) fn write_file_atomically(target: &Path, bytes: &[u8]) -> Result<(), String> {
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
            "failed to write temporary file {}: {err}",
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
    fn all_six_agent_presets_have_distinct_paths_and_printable_configs() {
        let home = Path::new("/Users/tester");
        let presets = [
            (
                AgentPreset::Claude,
                "claude",
                HookPresetKind::SettingsJson,
                "/Users/tester/.claude/settings.json",
            ),
            (
                AgentPreset::Codex,
                "codex",
                HookPresetKind::WrapperScript,
                "/Users/tester/.config/wells/hooks/codex-notify.sh",
            ),
            (
                AgentPreset::Gemini,
                "gemini",
                HookPresetKind::SettingsJson,
                "/Users/tester/.gemini/settings.json",
            ),
            (
                AgentPreset::Opencode,
                "opencode",
                HookPresetKind::WrapperScript,
                "/Users/tester/.config/wells/hooks/opencode-wrapper.sh",
            ),
            (
                AgentPreset::Cursor,
                "cursor",
                HookPresetKind::WrapperScript,
                "/Users/tester/.config/wells/hooks/cursor-wrapper.sh",
            ),
            (
                AgentPreset::Agy,
                "agy",
                HookPresetKind::SettingsJson,
                "/Users/tester/.gemini/antigravity/settings.json",
            ),
        ];

        for (preset, name, kind, expected_path) in presets {
            assert_eq!(preset.as_str(), name);
            assert_eq!(preset.kind(), kind);
            assert_eq!(
                preset.default_settings_path_for_home(home),
                PathBuf::from(expected_path)
            );
            let rendered = render_hooks_print(preset, "wells").expect("render hooks print");
            match kind {
                HookPresetKind::SettingsJson => {
                    let parsed: Value =
                        serde_json::from_str(&rendered).expect("settings preset must print JSON");
                    assert!(parsed["hooks"].is_object());
                }
                HookPresetKind::WrapperScript => {
                    assert!(rendered.starts_with("#!/bin/sh\n"));
                    assert!(rendered.contains("WELLS_SESSION_ID"));
                    assert!(rendered.contains(&format!("--app {name}")));
                }
            }
        }

        // Empty wells_bin rejected across all presets.
        for preset in [
            AgentPreset::Claude,
            AgentPreset::Codex,
            AgentPreset::Gemini,
            AgentPreset::Opencode,
            AgentPreset::Cursor,
            AgentPreset::Agy,
        ] {
            assert!(render_hooks_print(preset, "   ").is_err());
        }
    }

    #[test]
    fn is_wells_managed_command_distinguishes_wells_legacy_ingest_and_user_hooks() {
        assert!(is_wells_managed_command(&build_claude_hook_command(
            "wells",
            "hooks ingest --state working --app claude"
        )));
        assert!(is_wells_managed_command(&build_claude_hook_command(
            "/Users/alice/My Tools/wells",
            "hooks ingest --state blocked --app claude --message \"Needs attention\""
        )));
        assert!(is_wells_managed_command(&build_claude_hook_command(
            "wells",
            "report --state working --app claude"
        )));
        assert!(is_wells_managed_command("wells report --state done"));
        assert!(is_wells_managed_command(
            "/usr/local/bin/wells report --state working"
        ));
        assert!(is_wells_managed_command(
            "/usr/local/bin/wells hooks ingest --state done --app gemini"
        ));

        assert!(!is_wells_managed_command("echo hello"));
        assert!(!is_wells_managed_command(
            "afplay /System/Library/Sounds/Ping.aiff"
        ));
        assert!(!is_wells_managed_command("my-tool --wells-mode"));
        assert!(!is_wells_managed_command(
            "notify-send \"claude report ready\""
        ));
        assert!(!is_wells_managed_command("wells hooks print claude"));
    }

    #[test]
    fn parse_hook_stdin_payload_handles_valid_variants_and_malformed_inputs() {
        // 1. Standard Claude Code Notification JSON payload.
        let claude = br#"{"session_id":"sess-claude-42","hook_event_name":"Notification","message":"Approve Bash command?"}"#;
        let parsed = parse_hook_stdin_payload(claude);
        assert_eq!(parsed.session_hash.as_deref(), Some("sess-claude-42"));
        assert_eq!(parsed.message.as_deref(), Some("Approve Bash command?"));
        assert_eq!(parsed.task_summary, None);

        // 2. Codex notify JSON payload (kebab-case thread-id + last-assistant-message).
        let codex = br#"{"type":"agent-turn-complete","thread-id":"thr-99","last-assistant-message":"Finished refactor"}"#;
        let parsed = parse_hook_stdin_payload(codex);
        assert_eq!(parsed.session_hash.as_deref(), Some("thr-99"));
        assert_eq!(parsed.message.as_deref(), Some("Finished refactor"));

        // 3. Antigravity / camelCase conversationId + task.
        let agy =
            br#"{"conversationId":"conv-abc","reason":"Need API key","task":"Deploy staging"}"#;
        let parsed = parse_hook_stdin_payload(agy);
        assert_eq!(parsed.session_hash.as_deref(), Some("conv-abc"));
        assert_eq!(parsed.message.as_deref(), Some("Need API key"));
        assert_eq!(parsed.task_summary.as_deref(), Some("Deploy staging"));

        // 4. Nested session.id fallback.
        let nested = br#"{"session":{"id":"nested-77"}}"#;
        let parsed = parse_hook_stdin_payload(nested);
        assert_eq!(parsed.session_hash.as_deref(), Some("nested-77"));
        assert_eq!(parsed.message, None);

        // 5. Missing session_id / whitespace-only values ignored cleanly.
        let missing = br#"{"session_id":"   ","hook_event_name":"Stop"}"#;
        assert_eq!(
            parse_hook_stdin_payload(missing),
            HookStdinPayload::default()
        );

        // 6. Empty, malformed, non-object, and invalid UTF-8 inputs never panic.
        assert_eq!(parse_hook_stdin_payload(b""), HookStdinPayload::default());
        assert_eq!(
            parse_hook_stdin_payload(b"   \n\t "),
            HookStdinPayload::default()
        );
        assert_eq!(
            parse_hook_stdin_payload(b"{not-valid-json"),
            HookStdinPayload::default()
        );
        assert_eq!(
            parse_hook_stdin_payload(b"[1, 2, 3]"),
            HookStdinPayload::default()
        );
        assert_eq!(
            parse_hook_stdin_payload(&[0xff, 0xfe, 0xfd]),
            HookStdinPayload::default()
        );

        // 7. Overlong messages are truncated safely on char boundaries.
        let long_msg = "a".repeat(MAX_EXTRACTED_MESSAGE_CHARS + 50);
        let payload = json!({ "session_id": "s1", "message": long_msg }).to_string();
        let parsed = parse_hook_stdin_payload(payload.as_bytes());
        assert_eq!(parsed.session_hash.as_deref(), Some("s1"));
        let msg = parsed.message.expect("truncated message");
        assert!(msg.ends_with("..."));
        assert_eq!(msg.chars().count(), MAX_EXTRACTED_MESSAGE_CHARS + 3);
    }

    #[test]
    fn settings_hooks_config_generates_expected_events_for_claude_gemini_and_agy() {
        let claude = settings_hooks_config(AgentPreset::Claude, "wells")
            .expect("generate claude hooks config");
        let hooks = claude["hooks"].as_object().expect("hooks object");
        assert_eq!(hooks.len(), 8);
        for event in [
            "SubagentStart",
            "SubagentStop",
            "TeammateIdle",
            "TaskCreated",
            "TaskCompleted",
        ] {
            let command = hooks[event][0]["hooks"][0]["command"].as_str().unwrap();
            assert!(command.contains(&format!("wells hooks activity --event {event}")));
        }
        assert!(
            hooks["PreToolUse"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("wells hooks ingest --state working --app claude")
        );
        assert!(
            hooks["Notification"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains(
                    "wells hooks ingest --state blocked --app claude --message \"Needs attention\""
                )
        );
        assert!(
            hooks["Stop"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("wells hooks ingest --state done --app claude")
        );

        let gemini =
            settings_hooks_config(AgentPreset::Gemini, "wells").expect("generate gemini config");
        let gh = gemini["hooks"].as_object().expect("gemini hooks object");
        assert!(gh.contains_key("BeforeTool"));
        assert!(gh.contains_key("Notification"));
        assert!(gh.contains_key("AfterAgent"));
        assert!(
            gh["BeforeTool"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("--app gemini")
        );

        let agy = settings_hooks_config(AgentPreset::Agy, "wells").expect("generate agy config");
        let ah = agy["hooks"].as_object().expect("agy hooks object");
        assert!(ah.contains_key("PreToolUse"));
        assert!(ah.contains_key("Notification"));
        assert!(ah.contains_key("Stop"));
        assert!(
            ah["Stop"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("--app agy")
        );

        assert!(settings_hooks_config(AgentPreset::Claude, "   ").is_err());
        assert!(settings_hooks_config(AgentPreset::Codex, "wells").is_err());
    }

    #[test]
    fn claude_activity_uses_only_allowlisted_metadata_from_the_matching_event() {
        let raw = br#"{
            "hook_event_name":"SubagentStop",
            "agent_id":"agent-1",
            "session_id":"provider-1",
            "agent_type":"plugin:reviewer",
            "model":"unsafe\ntext",
            "last_assistant_message":"private content",
            "agent_transcript_path":"/path/to/transcript.jsonl"
        }"#;
        let observation = parse_claude_activity(raw, ClaudeActivityEvent::SubagentStop, 123)
            .expect("metadata from the requested hook");
        assert_eq!(observation.kind, ActivityKind::Subagent);
        assert_eq!(observation.state, ActivityState::Completed);
        assert_eq!(observation.id, "agent-1");
        assert_eq!(
            observation.provider_session_id.as_deref(),
            Some("provider-1")
        );
        assert_eq!(observation.role.as_deref(), Some("plugin:reviewer"));
        assert_eq!(observation.model, None);
        assert_eq!(observation.started_at_ms, None);
        assert_eq!(observation.updated_at_ms, 123);
        assert!(parse_claude_activity(raw, ClaudeActivityEvent::SubagentStart, 123).is_none());
        for invalid in [
            b"{".as_slice(),
            br#"{"agent_id":"child"}"#,
            br#"{"hook_event_name":"SubagentStop","agent_id":"../../other"}"#,
            br#"{"hook_event_name":"SubagentStop","agent_id":123}"#,
        ] {
            assert!(
                parse_claude_activity(invalid, ClaudeActivityEvent::SubagentStop, 123).is_none()
            );
        }
    }

    #[test]
    fn merge_claude_settings_from_empty_or_none_creates_all_hooks() {
        for input in [None, Some(""), Some("   \n\t  ")] {
            let (merged, report) = merge_settings_hooks(AgentPreset::Claude, input, "wells")
                .expect("merge into empty settings");
            assert!(report.changed());
            assert_eq!(report.added, claude_event_names());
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
            merge_settings_hooks(AgentPreset::Claude, Some(existing), "/custom/wells")
                .expect("merge existing");
        assert!(report.changed());
        assert_eq!(report.added, claude_event_names());

        assert_eq!(merged["theme"].as_str(), Some("dark"));
        assert_eq!(
            merged["permissions"]["allow"][0].as_str(),
            Some("Bash(git status)")
        );
        assert_eq!(
            merged["hooks"]["PostToolUse"][0]["hooks"][0]["command"].as_str(),
            Some("echo user-post-tool")
        );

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
                .contains("/custom/wells hooks ingest --state working --app claude")
        );
    }

    #[test]
    fn merge_claude_settings_is_idempotent_and_upgrades_legacy_report_hooks_in_place() {
        let legacy = r#"{
            "hooks": {
                "PreToolUse": [{
                    "matcher": "",
                    "hooks": [{
                        "type": "command",
                        "command": "[ -n \"${WELLS_SESSION_ID:-}\" ] && wells report --state working --app claude || true"
                    }]
                }],
                "Notification": [{
                    "matcher": "",
                    "hooks": [{
                        "type": "command",
                        "command": "[ -n \"${WELLS_SESSION_ID:-}\" ] && wells report --state blocked --app claude --message \"Needs attention\" || true"
                    }]
                }],
                "Stop": [{
                    "matcher": "",
                    "hooks": [{
                        "type": "command",
                        "command": "[ -n \"${WELLS_SESSION_ID:-}\" ] && wells report --state done --app claude || true"
                    }]
                }]
            }
        }"#;

        let (upgraded, r_upgrade) =
            merge_settings_hooks(AgentPreset::Claude, Some(legacy), "wells")
                .expect("upgrade legacy hooks");
        assert!(r_upgrade.changed());
        assert_eq!(r_upgrade.added, claude_event_names()[3..]);
        assert_eq!(
            r_upgrade.updated,
            vec!["PreToolUse", "Notification", "Stop"]
        );

        let serialized = serde_json::to_string_pretty(&upgraded).expect("serialize upgraded");
        let (second, r2) = merge_settings_hooks(AgentPreset::Claude, Some(&serialized), "wells")
            .expect("second merge");
        assert!(!r2.changed());
        assert_eq!(r2.unchanged, claude_event_names());
        assert_eq!(upgraded, second);

        // Re-running with a different `--wells-bin` updates in place without duplicating entries.
        let (third, r3) = merge_settings_hooks(
            AgentPreset::Claude,
            Some(&serialized),
            "/opt/homebrew/bin/wells",
        )
        .expect("third merge with new wells_bin");
        assert!(r3.changed());
        assert!(r3.added.is_empty());
        assert_eq!(r3.updated, claude_event_names());
        for event in claude_event_names() {
            let arr = third["hooks"][event].as_array().expect("event array");
            assert_eq!(arr.len(), 1, "event {event} must not duplicate entries");
            assert!(
                arr[0]["hooks"][0]["command"]
                    .as_str()
                    .unwrap()
                    .contains("/opt/homebrew/bin/wells hooks ")
            );
        }
    }

    #[test]
    fn adding_claude_activity_hooks_preserves_custom_reporting_on_those_events() {
        let existing = json!({
            "hooks": {
                "TaskCompleted": [{
                    "hooks": [
                        {"type": "command", "command": "wells report --state working"},
                        {"type": "command", "command": "wells hooks activity --event TaskCompleted && log-task"},
                        {"type": "command", "command": format!("{HOOK_SESSION_GUARD}log-task && wells hooks activity --event TaskCompleted || true")}
                    ]
                }]
            }
        });
        let config = existing.to_string();
        let (merged, report) =
            merge_settings_hooks(AgentPreset::Claude, Some(&config), "/custom wells/bin").unwrap();
        assert!(report.added.iter().any(|event| event == "TaskCompleted"));
        let hooks = merged["hooks"]["TaskCompleted"].as_array().unwrap();
        assert_eq!(hooks.len(), 2);
        assert_eq!(hooks[0], existing["hooks"]["TaskCompleted"][0]);
        let config = merged.to_string();
        let (second, report) =
            merge_settings_hooks(AgentPreset::Claude, Some(&config), "/custom wells/bin").unwrap();
        assert!(!report.changed());
        assert_eq!(second, merged);
    }

    fn claude_event_names() -> Vec<&'static str> {
        CLAUDE_HOOK_EVENTS.iter().map(|(name, _)| *name).collect()
    }

    #[test]
    fn merge_settings_hooks_rejects_malformed_or_non_object_json() {
        assert!(
            merge_settings_hooks(AgentPreset::Claude, Some("{ not valid json"), "wells").is_err()
        );
        assert!(
            merge_settings_hooks(
                AgentPreset::Claude,
                Some(r#"["not", "an", "object"]"#),
                "wells"
            )
            .is_err()
        );
        assert!(
            merge_settings_hooks(
                AgentPreset::Claude,
                Some(r#"{"hooks": "not-an-object"}"#),
                "wells"
            )
            .is_err()
        );
        assert!(
            merge_settings_hooks(
                AgentPreset::Claude,
                Some(r#"{"hooks": {"PreToolUse": "not-an-array"}}"#),
                "wells"
            )
            .is_err()
        );
    }

    #[test]
    fn atomic_install_creates_parent_dirs_writes_valid_json_and_creates_backup() {
        let root = unique_temp_dir("atomic-install");
        let settings_path = root.join("nested").join("claude").join("settings.json");

        // 1. Dry-run on non-existent path creates nothing.
        let dry = install_settings_hooks(AgentPreset::Claude, &settings_path, "wells", true)
            .expect("dry run");
        assert!(dry.dry_run);
        assert!(dry.report.changed());
        assert!(!settings_path.exists());
        assert!(!backup_path_for(&settings_path).exists());

        // 2. First install creates nested directories & valid settings.json, no backup (file was new).
        let first = install_settings_hooks(AgentPreset::Claude, &settings_path, "wells", false)
            .expect("first install");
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
        let second =
            install_settings_hooks(AgentPreset::Claude, &settings_path, "/bin/wells", false)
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
        let third =
            install_settings_hooks(AgentPreset::Claude, &settings_path, "/bin/wells", false)
                .expect("idempotent reinstall");
        assert!(!third.report.changed());
        assert!(third.backup_path.is_none());
        assert_eq!(
            fs::read_to_string(bak_path).expect("original backup still intact"),
            user_original
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn wrapper_install_writes_executable_script_idempotently_with_backup() {
        let root = unique_temp_dir("wrapper-install");
        let script_path = root.join("hooks").join("codex-notify.sh");

        let dry = install_preset_hooks(AgentPreset::Codex, &script_path, "wells", true)
            .expect("dry run wrapper");
        assert!(dry.dry_run);
        assert!(dry.report.changed());
        assert_eq!(dry.report.added, vec!["codex"]);
        assert!(!script_path.exists());

        let first = install_preset_hooks(AgentPreset::Codex, &script_path, "wells", false)
            .expect("install wrapper");
        assert!(first.report.changed());
        assert!(first.backup_path.is_none());
        assert!(script_path.exists());

        #[cfg(unix)]
        {
            let mode = fs::metadata(&script_path)
                .expect("wrapper metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "wrapper script must be executable");
        }

        // Idempotent reinstall.
        let second = install_preset_hooks(AgentPreset::Codex, &script_path, "wells", false)
            .expect("idempotent wrapper reinstall");
        assert!(!second.report.changed());
        assert_eq!(second.report.unchanged, vec!["codex"]);
        assert!(second.backup_path.is_none());

        // Update with a new binary path writes backup and updates in place.
        let third = install_preset_hooks(AgentPreset::Codex, &script_path, "/opt/bin/wells", false)
            .expect("update wrapper bin");
        assert!(third.report.changed());
        assert_eq!(third.report.updated, vec!["codex"]);
        assert!(third.backup_path.is_some());
        let updated_content = fs::read_to_string(&script_path).expect("read updated wrapper");
        assert!(updated_content.contains("/opt/bin/wells hooks ingest --state done --app codex"));

        let _ = fs::remove_dir_all(&root);
    }
}

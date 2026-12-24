//! Personal and project single-task agent templates plus deterministic first-message delivery
//! specifications (ADR-0020, F36).
//!
//! Supports two scopes with project-over-personal precedence:
//! - **Project**: `<cwd>/.wells/templates/<name>.md` (and `.json`)
//! - **Personal**: `$WELLS_TEMPLATES_DIR` or `~/.config/wells/templates/<name>.md` (and `.json`)

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use wells_protocol::AgentKind;

use crate::adapters::AgentRegistry;
use crate::error::CoreError;
use crate::session::{
    MAX_LABEL_VALUE_LEN, parse_label_kv, validate_label_key, validate_label_value,
};

/// Environment variable overriding the personal templates directory (defaults to
/// `~/.config/wells/templates`).
pub const ENV_WELLS_TEMPLATES_DIR: &str = "WELLS_TEMPLATES_DIR";

/// Default timeout (in milliseconds) while waiting for a session to become ready in `stdin` mode.
pub const DEFAULT_TEMPLATE_READY_TIMEOUT_MS: u64 = 10_000;

/// Session label key identifying the single-task template used to spawn a session.
pub const LABEL_TEMPLATE: &str = "wells.template";

/// Session label key recording the first-message delivery mode (`arg` or `stdin`).
pub const LABEL_FIRST_MESSAGE_MODE: &str = "wells.first_message.mode";

/// Session label key recording the first-message delivery outcome status.
pub const LABEL_FIRST_MESSAGE_STATUS: &str = "wells.first_message.status";

/// Session label key recording an optional sanitized detail for the first-message outcome.
pub const LABEL_FIRST_MESSAGE_DETAIL: &str = "wells.first_message.detail";

const MAX_TEMPLATE_NAME_LEN: usize = 128;

/// Discovery scope of a template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateScope {
    /// Project-local template under `<cwd>/.wells/templates/`.
    Project,
    /// User-personal template under `~/.config/wells/templates/` (or `$WELLS_TEMPLATES_DIR`).
    Personal,
}

impl TemplateScope {
    /// Canonical lowercase representation (`"project"` or `"personal"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Personal => "personal",
        }
    }
}

impl fmt::Display for TemplateScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// On-disk file format of a template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateFormat {
    /// Markdown file with optional YAML-subset frontmatter delimited by `---`.
    Markdown,
    /// Structured JSON template file.
    Json,
}

impl TemplateFormat {
    /// Canonical lowercase representation (`"markdown"` or `"json"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Json => "json",
        }
    }
}

impl fmt::Display for TemplateFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How the composed first message (`<body>\n\n<task>`) is delivered to the spawned session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstMessageMode {
    /// Pass the composed first message as the final positional CLI launch argument (zero boot-race).
    #[default]
    Arg,
    /// Wait until the session signals readiness (OSC 7501 status or `ready_pattern`), then send
    /// the message ONCE via `session.send` without ever retrying or double-sending.
    Stdin,
}

impl FirstMessageMode {
    /// Canonical lowercase representation (`"arg"` or `"stdin"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Arg => "arg",
            Self::Stdin => "stdin",
        }
    }
}

impl fmt::Display for FirstMessageMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for FirstMessageMode {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "arg" => Ok(Self::Arg),
            "stdin" => Ok(Self::Stdin),
            other => Err(format!(
                "invalid first_message_mode {other:?}; expected `arg` or `stdin`"
            )),
        }
    }
}

/// Inspectable outcome status of first-message delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstMessageStatus {
    /// No template body or runtime task was provided, so no first message was sent.
    NotRequested,
    /// First message was passed directly as a positional CLI argument at spawn time.
    PassedAsArg,
    /// Session reached a ready state and the first message was sent once via `session.send`.
    SentAfterReady,
    /// Session did not become ready before `ready_timeout_ms`; message was NOT sent.
    TimedOut,
    /// Session exited before reaching a ready state; message was NOT sent.
    SessionExitedBeforeReady,
    /// Single `session.send` attempt failed after ready; message was NOT retried.
    SendFailed,
    /// Session was spawned and the `stdin` first message has not been delivered yet.
    Pending,
}

impl FirstMessageStatus {
    /// Canonical snake_case representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotRequested => "not_requested",
            Self::PassedAsArg => "passed_as_arg",
            Self::SentAfterReady => "sent_after_ready",
            Self::TimedOut => "timed_out",
            Self::SessionExitedBeforeReady => "session_exited_before_ready",
            Self::SendFailed => "send_failed",
            Self::Pending => "pending",
        }
    }
}

impl fmt::Display for FirstMessageStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured, inspectable record of a single-task template's first-message delivery outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirstMessageOutcome {
    /// Delivery mode requested (`arg` or `stdin`).
    pub mode: FirstMessageMode,
    /// `true` iff the first message was actually passed or written to the session.
    pub sent: bool,
    /// Exact delivery status.
    pub status: FirstMessageStatus,
    /// Optional human-readable diagnostic detail (e.g., ready signal matched or failure reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl FirstMessageOutcome {
    /// Outcome when neither template body nor runtime task produced a non-empty first message.
    pub fn not_requested(mode: FirstMessageMode) -> Self {
        Self {
            mode,
            sent: false,
            status: FirstMessageStatus::NotRequested,
            detail: None,
        }
    }

    /// Outcome recorded at spawn time before a `stdin` first message is delivered.
    pub fn pending() -> Self {
        Self {
            mode: FirstMessageMode::Stdin,
            sent: false,
            status: FirstMessageStatus::Pending,
            detail: None,
        }
    }

    /// Outcome when the first message was passed as a positional launch argument.
    pub fn passed_as_arg() -> Self {
        Self {
            mode: FirstMessageMode::Arg,
            sent: true,
            status: FirstMessageStatus::PassedAsArg,
            detail: None,
        }
    }

    /// Outcome when the session became ready and the message was sent once via `session.send`.
    pub fn sent_after_ready(detail: Option<String>) -> Self {
        Self {
            mode: FirstMessageMode::Stdin,
            sent: true,
            status: FirstMessageStatus::SentAfterReady,
            detail,
        }
    }

    /// Outcome when waiting for readiness timed out without sending the message.
    pub fn timed_out(timeout_ms: u64, ready_pattern: Option<&str>) -> Self {
        let detail = match ready_pattern {
            Some(pat) => format!(
                "session did not become ready (OSC 7501 status or pattern {pat:?}) within {timeout_ms}ms; first message not sent"
            ),
            None => format!(
                "session did not report ready (OSC 7501 status) within {timeout_ms}ms; first message not sent"
            ),
        };
        Self {
            mode: FirstMessageMode::Stdin,
            sent: false,
            status: FirstMessageStatus::TimedOut,
            detail: Some(detail),
        }
    }

    /// Outcome when the session exited before reaching a ready state.
    pub fn session_exited_before_ready(detail: impl Into<String>) -> Self {
        Self {
            mode: FirstMessageMode::Stdin,
            sent: false,
            status: FirstMessageStatus::SessionExitedBeforeReady,
            detail: Some(detail.into()),
        }
    }

    /// Outcome when the single `session.send` call failed (never retried).
    pub fn send_failed(detail: impl Into<String>) -> Self {
        Self {
            mode: FirstMessageMode::Stdin,
            sent: false,
            status: FirstMessageStatus::SendFailed,
            detail: Some(detail.into()),
        }
    }

    /// Returns `true` if delivery failed (timed out, exited early, or send failed).
    pub fn is_failure(&self) -> bool {
        matches!(
            self.status,
            FirstMessageStatus::TimedOut
                | FirstMessageStatus::SessionExitedBeforeReady
                | FirstMessageStatus::SendFailed
        )
    }

    /// Converts this outcome into validated `wells.first_message.*` session labels for persistence
    /// and later inspection via `wells ls --label`, `wells logs`, or `session.get`.
    pub fn to_labels(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        map.insert(
            LABEL_FIRST_MESSAGE_MODE.to_owned(),
            self.mode.as_str().to_owned(),
        );
        map.insert(
            LABEL_FIRST_MESSAGE_STATUS.to_owned(),
            self.status.as_str().to_owned(),
        );
        if let Some(ref raw_detail) = self.detail {
            let sanitized = sanitize_label_value(raw_detail);
            if !sanitized.is_empty() {
                map.insert(LABEL_FIRST_MESSAGE_DETAIL.to_owned(), sanitized);
            }
        }
        map
    }
}

/// Complete loaded single-task agent template definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTemplate {
    /// Canonical safe template name (`[A-Za-z0-9._-]`).
    pub name: String,
    /// Scope from which this template was loaded (`project` or `personal`).
    pub scope: TemplateScope,
    /// Source file format (`markdown` or `json`).
    pub format: TemplateFormat,
    /// Concrete filesystem path of the template file.
    pub source_path: PathBuf,
    /// Optional human-readable description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional target coding-agent kind (e.g., `claude`, `codex`, `shell`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentKind>,
    /// Optional explicit command executable and prefix arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// Additional arguments appended after `command` (or the adapter's default binary).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Optional default working directory for sessions launched from this template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Default `key=value` session labels attached when launching this template.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// First-message delivery mode (`arg` or `stdin`).
    #[serde(default)]
    pub first_message_mode: FirstMessageMode,
    /// Optional timeout in milliseconds for `stdin` readiness wait (defaults to 10000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_timeout_ms: Option<u64>,
    /// Optional VT100 output readiness pattern for `stdin` mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_pattern: Option<String>,
    /// Trimmed template instruction body.
    #[serde(default)]
    pub body: String,
}

impl AgentTemplate {
    /// Effective readiness timeout in milliseconds for `stdin` mode.
    pub fn effective_ready_timeout_ms(&self) -> u64 {
        self.ready_timeout_ms
            .unwrap_or(DEFAULT_TEMPLATE_READY_TIMEOUT_MS)
    }

    /// Converts this template into a [`TemplateSummary`] for listing.
    pub fn to_summary(&self, shadows_personal: bool) -> TemplateSummary {
        TemplateSummary {
            name: self.name.clone(),
            scope: self.scope,
            format: self.format,
            source_path: self.source_path.clone(),
            shadows_personal,
            description: self.description.clone(),
            agent: self.agent.clone(),
            first_message_mode: self.first_message_mode,
        }
    }
}

/// Summary row returned by [`discover_templates`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateSummary {
    /// Canonical template name (matches lookup key).
    pub name: String,
    /// Active scope (`project` or `personal`).
    pub scope: TemplateScope,
    /// Source file format (`markdown` or `json`).
    pub format: TemplateFormat,
    /// Source file path.
    pub source_path: PathBuf,
    /// `true` when this project template overrides a personal template with the same name.
    pub shadows_personal: bool,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional configured agent kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentKind>,
    /// Configured first-message delivery mode.
    pub first_message_mode: FirstMessageMode,
}

/// Dry-run preview produced by [`render_template_preview`] without spawning a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplatePreview {
    /// Template name.
    pub name: String,
    /// Template scope (`project` or `personal`).
    pub scope: TemplateScope,
    /// Source file path.
    pub source_path: PathBuf,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Resolved coding-agent kind.
    pub agent_kind: AgentKind,
    /// Base command argv before positional first-message injection.
    pub base_command: Vec<String>,
    /// Final resolved command argv (includes composed message as last arg when mode is `arg`).
    pub command: Vec<String>,
    /// Optional template default working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Merged session labels (always includes `wells.template=<name>`).
    pub labels: BTreeMap<String, String>,
    /// Effective first-message delivery mode.
    pub first_message_mode: FirstMessageMode,
    /// Composed first message (`<body trimmed>\n\n<task>`), if non-empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composed_message: Option<String>,
    /// Effective readiness timeout in milliseconds (relevant when mode is `stdin`).
    pub ready_timeout_ms: u64,
    /// Optional readiness pattern (relevant when mode is `stdin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_pattern: Option<String>,
}

/// Returns `<cwd>/.wells/templates`.
pub fn project_templates_dir(cwd: &Path) -> PathBuf {
    cwd.join(".wells").join("templates")
}

/// Resolves the personal templates directory (`$WELLS_TEMPLATES_DIR` if set and non-empty,
/// otherwise `~/.config/wells/templates`).
pub fn default_personal_templates_dir() -> Option<PathBuf> {
    if let Ok(raw) = env::var(ENV_WELLS_TEMPLATES_DIR) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("wells")
            .join("templates"),
    )
}

/// Validates that `name` is a safe template identifier (`[A-Za-z0-9._-]`, non-empty,
/// length <= 128, no leading `.`, no `..`, no path separators).
pub fn validate_template_name(name: &str) -> Result<(), CoreError> {
    let valid = !name.is_empty()
        && name.len() <= MAX_TEMPLATE_NAME_LEN
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !valid {
        return Err(CoreError::UnsafeTemplateName {
            name: name.to_owned(),
        });
    }
    Ok(())
}

/// Composes the first message from template `body` and optional runtime `task`.
///
/// - Both non-empty -> `Some("<body trimmed>\n\n<task trimmed>")`
/// - Only body non-empty -> `Some("<body trimmed>")`
/// - Only task non-empty -> `Some("<task trimmed>")`
/// - Both empty -> `None`
pub fn compose_first_message(body: &str, task: Option<&str>) -> Option<String> {
    let trimmed_body = body.trim();
    let trimmed_task = task.map(str::trim).unwrap_or("");
    match (trimmed_body.is_empty(), trimmed_task.is_empty()) {
        (true, true) => None,
        (false, true) => Some(trimmed_body.to_owned()),
        (true, false) => Some(trimmed_task.to_owned()),
        (false, false) => Some(format!("{trimmed_body}\n\n{trimmed_task}")),
    }
}

/// Discovers all valid project and personal templates with deterministic project-over-personal
/// precedence, sorted alphabetically by template name.
///
/// When a project template has the same name as a personal template, the project template wins
/// and is returned with `shadows_personal: true`.
pub fn discover_templates(cwd: &Path, personal_dir: Option<&Path>) -> Vec<TemplateSummary> {
    let mut personal_map: BTreeMap<String, AgentTemplate> = BTreeMap::new();
    if let Some(dir) = personal_dir {
        scan_template_dir(dir, TemplateScope::Personal, &mut personal_map);
    }

    let mut project_map: BTreeMap<String, AgentTemplate> = BTreeMap::new();
    let proj_dir = project_templates_dir(cwd);
    scan_template_dir(&proj_dir, TemplateScope::Project, &mut project_map);

    let mut merged: BTreeMap<String, TemplateSummary> = BTreeMap::new();
    for (name, tpl) in &personal_map {
        merged.insert(name.clone(), tpl.to_summary(false));
    }
    for (name, tpl) in &project_map {
        let shadows = personal_map.contains_key(name);
        merged.insert(name.clone(), tpl.to_summary(shadows));
    }

    merged.into_values().collect()
}

/// Loads a single template by `name` with deterministic project-over-personal precedence.
///
/// Search order:
/// 1. `<cwd>/.wells/templates/<name>.md`
/// 2. `<cwd>/.wells/templates/<name>.json`
/// 3. `<personal_dir>/<name>.md`
/// 4. `<personal_dir>/<name>.json`
pub fn load_template(
    name: &str,
    cwd: &Path,
    personal_dir: Option<&Path>,
) -> Result<AgentTemplate, CoreError> {
    validate_template_name(name)?;

    let project_dir = project_templates_dir(cwd);
    let mut candidates: Vec<(PathBuf, TemplateScope, TemplateFormat)> = vec![
        (
            project_dir.join(format!("{name}.md")),
            TemplateScope::Project,
            TemplateFormat::Markdown,
        ),
        (
            project_dir.join(format!("{name}.json")),
            TemplateScope::Project,
            TemplateFormat::Json,
        ),
    ];

    if let Some(dir) = personal_dir {
        candidates.push((
            dir.join(format!("{name}.md")),
            TemplateScope::Personal,
            TemplateFormat::Markdown,
        ));
        candidates.push((
            dir.join(format!("{name}.json")),
            TemplateScope::Personal,
            TemplateFormat::Json,
        ));
    }

    for (path, scope, format) in candidates {
        if path.is_file() {
            return load_template_from_path(&path, name, scope, format);
        }
    }

    Err(CoreError::TemplateNotFound {
        name: name.to_owned(),
    })
}

/// Renders a dry-run [`TemplatePreview`] for `template` and optional runtime `task` using
/// the built-in [`AgentRegistry`].
pub fn render_template_preview(template: &AgentTemplate, task: Option<&str>) -> TemplatePreview {
    render_template_preview_with_registry(template, task, &AgentRegistry::builtin(), None, None)
}

/// Renders a dry-run [`TemplatePreview`] with an explicit [`AgentRegistry`] and optional runtime
/// overrides (`mode_override`, `ready_timeout_override`).
pub fn render_template_preview_with_registry(
    template: &AgentTemplate,
    task: Option<&str>,
    registry: &AgentRegistry,
    mode_override: Option<FirstMessageMode>,
    ready_timeout_override: Option<u64>,
) -> TemplatePreview {
    let first_message_mode = mode_override.unwrap_or(template.first_message_mode);
    let ready_timeout_ms =
        ready_timeout_override.unwrap_or_else(|| template.effective_ready_timeout_ms());

    let mut base_command: Vec<String> = match &template.command {
        Some(cmd) if !cmd.is_empty() => cmd.clone(),
        _ => {
            let kind = template.agent.clone().unwrap_or(AgentKind::Shell);
            let binary = registry
                .get(&kind)
                .map(|adapter| adapter.cli_binary.clone())
                .unwrap_or_else(|| kind.as_str().to_owned());
            vec![binary]
        }
    };
    base_command.extend(template.args.iter().cloned());

    let agent_kind = template
        .agent
        .clone()
        .unwrap_or_else(|| registry.detect_from_command(&base_command));

    let composed_message = compose_first_message(&template.body, task);

    let mut command = base_command.clone();
    if first_message_mode == FirstMessageMode::Arg
        && let Some(ref msg) = composed_message
    {
        command.push(msg.clone());
    }

    let mut labels = template.labels.clone();
    labels.insert(LABEL_TEMPLATE.to_owned(), template.name.clone());

    TemplatePreview {
        name: template.name.clone(),
        scope: template.scope,
        source_path: template.source_path.clone(),
        description: template.description.clone(),
        agent_kind,
        base_command,
        command,
        cwd: template.cwd.clone(),
        labels,
        first_message_mode,
        composed_message,
        ready_timeout_ms,
        ready_pattern: template.ready_pattern.clone(),
    }
}

/// Parses a Markdown template with optional YAML-subset frontmatter delimited by `---`.
pub fn parse_markdown_template(
    raw: &str,
    default_name: &str,
    scope: TemplateScope,
    source_path: PathBuf,
) -> Result<AgentTemplate, CoreError> {
    let normalized = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .replace("\r\n", "\n");
    let (frontmatter_opt, body) = split_frontmatter(&normalized, &source_path)?;

    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut agent: Option<AgentKind> = None;
    let mut command: Option<Vec<String>> = None;
    let mut args: Vec<String> = Vec::new();
    let mut cwd: Option<String> = None;
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut first_message_mode = FirstMessageMode::default();
    let mut ready_timeout_ms: Option<u64> = None;
    let mut ready_pattern: Option<String> = None;

    if let Some(fm) = frontmatter_opt {
        let lines: Vec<&str> = fm.lines().collect();
        let mut idx = 0usize;
        while idx < lines.len() {
            let line = lines[idx];
            let line_no = idx + 2; // line 1 is opening `---`
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                idx += 1;
                continue;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                return Err(invalid_template(
                    Some(&source_path),
                    format!("line {line_no}: unexpected indentation in frontmatter"),
                ));
            }
            let Some((raw_key, raw_rest)) = line.split_once(':') else {
                return Err(invalid_template(
                    Some(&source_path),
                    format!("line {line_no}: expected `key: value` in frontmatter"),
                ));
            };
            let key = raw_key.trim();
            if key.is_empty() {
                return Err(invalid_template(
                    Some(&source_path),
                    format!("line {line_no}: empty frontmatter key"),
                ));
            }
            let value_raw = strip_unquoted_comment(raw_rest).trim();

            if value_raw.is_empty() {
                // Collect indented block items following `key:`.
                let mut block: Vec<(usize, &str)> = Vec::new();
                idx += 1;
                while idx < lines.len() {
                    let next_line = lines[idx];
                    let next_trimmed = next_line.trim();
                    if next_trimmed.is_empty() || next_trimmed.starts_with('#') {
                        idx += 1;
                        continue;
                    }
                    if next_line.starts_with(' ') || next_line.starts_with('\t') {
                        block.push((idx + 2, next_trimmed));
                        idx += 1;
                    } else {
                        break;
                    }
                }

                match key {
                    "command" => {
                        let items = parse_block_list(&block, &source_path, key)?;
                        command = Some(items);
                    }
                    "args" => {
                        args = parse_block_list(&block, &source_path, key)?;
                    }
                    "labels" => {
                        parse_block_labels(&block, &source_path, &mut labels)?;
                    }
                    "description" | "cwd" => {
                        if !block.is_empty() {
                            return Err(invalid_template(
                                Some(&source_path),
                                format!("line {line_no}: `{key}` expects a scalar string value"),
                            ));
                        }
                    }
                    "name" | "agent" | "first_message_mode" | "ready_timeout_ms"
                    | "ready_pattern" => {
                        return Err(invalid_template(
                            Some(&source_path),
                            format!("line {line_no}: `{key}` requires a non-empty value"),
                        ));
                    }
                    other => {
                        return Err(invalid_template(
                            Some(&source_path),
                            format!("line {line_no}: unknown frontmatter field {other:?}"),
                        ));
                    }
                }
                continue;
            }

            idx += 1;
            match key {
                "name" => {
                    let parsed = parse_scalar(value_raw, &source_path, line_no)?;
                    name = Some(parsed);
                }
                "description" => {
                    let parsed = parse_scalar(value_raw, &source_path, line_no)?;
                    if !parsed.is_empty() {
                        description = Some(parsed);
                    }
                }
                "agent" => {
                    let parsed = parse_scalar(value_raw, &source_path, line_no)?;
                    let kind = parsed.parse::<AgentKind>().map_err(|err| {
                        invalid_template(Some(&source_path), format!("line {line_no}: {err}"))
                    })?;
                    agent = Some(kind);
                }
                "command" => {
                    if value_raw.starts_with('[') {
                        command = Some(parse_inline_list(value_raw, &source_path, line_no)?);
                    } else {
                        let single = parse_scalar(value_raw, &source_path, line_no)?;
                        command = Some(vec![single]);
                    }
                }
                "args" => {
                    if value_raw.starts_with('[') {
                        args = parse_inline_list(value_raw, &source_path, line_no)?;
                    } else {
                        args = vec![parse_scalar(value_raw, &source_path, line_no)?];
                    }
                }
                "cwd" => {
                    let parsed = parse_scalar(value_raw, &source_path, line_no)?;
                    if !parsed.is_empty() {
                        cwd = Some(parsed);
                    }
                }
                "labels" => {
                    if value_raw.starts_with('{') {
                        parse_inline_map(value_raw, &source_path, line_no, &mut labels)?;
                    } else if value_raw.starts_with('[') {
                        let entries = parse_inline_list(value_raw, &source_path, line_no)?;
                        for entry in entries {
                            let (k, v) = parse_label_kv(&entry).map_err(|detail| {
                                invalid_template(
                                    Some(&source_path),
                                    format!("line {line_no}: {detail}"),
                                )
                            })?;
                            labels.insert(k, v);
                        }
                    } else {
                        return Err(invalid_template(
                            Some(&source_path),
                            format!(
                                "line {line_no}: `labels` expects a map (`{{k: v}}`), block map, or `k=v` list"
                            ),
                        ));
                    }
                }
                "first_message_mode" => {
                    let parsed = parse_scalar(value_raw, &source_path, line_no)?;
                    first_message_mode = parsed.parse::<FirstMessageMode>().map_err(|detail| {
                        invalid_template(Some(&source_path), format!("line {line_no}: {detail}"))
                    })?;
                }
                "ready_timeout_ms" => {
                    let parsed = parse_scalar(value_raw, &source_path, line_no)?;
                    let ms = parsed.parse::<u64>().map_err(|_| {
                        invalid_template(
                            Some(&source_path),
                            format!(
                                "line {line_no}: invalid ready_timeout_ms {parsed:?}; expected positive integer"
                            ),
                        )
                    })?;
                    ready_timeout_ms = Some(ms);
                }
                "ready_pattern" => {
                    let parsed = parse_scalar(value_raw, &source_path, line_no)?;
                    ready_pattern = Some(parsed);
                }
                other => {
                    return Err(invalid_template(
                        Some(&source_path),
                        format!("line {line_no}: unknown frontmatter field {other:?}"),
                    ));
                }
            }
        }
    }

    let final_name = name.unwrap_or_else(|| default_name.to_owned());
    let tpl = AgentTemplate {
        name: final_name,
        scope,
        format: TemplateFormat::Markdown,
        source_path,
        description,
        agent,
        command,
        args,
        cwd,
        labels,
        first_message_mode,
        ready_timeout_ms,
        ready_pattern,
        body: body.trim().to_owned(),
    };
    validate_template(&tpl)?;
    Ok(tpl)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum JsonCommandField {
    Single(String),
    List(Vec<String>),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonTemplateFile {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    agent: Option<AgentKind>,
    #[serde(default)]
    command: Option<JsonCommandField>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    #[serde(default)]
    first_message_mode: FirstMessageMode,
    #[serde(default)]
    ready_timeout_ms: Option<u64>,
    #[serde(default)]
    ready_pattern: Option<String>,
    #[serde(default, alias = "prompt")]
    body: Option<String>,
}

/// Parses a JSON template file.
pub fn parse_json_template(
    raw: &str,
    default_name: &str,
    scope: TemplateScope,
    source_path: PathBuf,
) -> Result<AgentTemplate, CoreError> {
    let parsed: JsonTemplateFile = serde_json::from_str(raw)
        .map_err(|err| invalid_template(Some(&source_path), format!("invalid JSON: {err}")))?;

    let command = parsed.command.map(|c| match c {
        JsonCommandField::Single(s) => vec![s],
        JsonCommandField::List(v) => v,
    });

    let tpl = AgentTemplate {
        name: parsed.name.unwrap_or_else(|| default_name.to_owned()),
        scope,
        format: TemplateFormat::Json,
        source_path,
        description: parsed.description.filter(|d| !d.trim().is_empty()),
        agent: parsed.agent,
        command,
        args: parsed.args,
        cwd: parsed.cwd.filter(|c| !c.trim().is_empty()),
        labels: parsed.labels,
        first_message_mode: parsed.first_message_mode,
        ready_timeout_ms: parsed.ready_timeout_ms,
        ready_pattern: parsed.ready_pattern,
        body: parsed.body.unwrap_or_default().trim().to_owned(),
    };
    validate_template(&tpl)?;
    Ok(tpl)
}

/// Evaluates whether VT100 `screen_text` matches a template `ready_pattern`.
///
/// Supports:
/// - Plain substring matching (e.g., `"READY"`, `"Claude Code"`, `"> "`)
/// - Alternation with `|` (e.g., `"READY|PROMPT>"`)
/// - Line anchors `^` (start of line) and `$` (end of line)
/// - Wildcards `.*` (0+ chars within a line) and `.+` (1+ chars within a line)
/// - Backslash escapes (`\|`, `\^`, `\$`, `\.`, `\\`)
///
/// Pure, zero-dependency, non-panicking, and bounded against catastrophic backtracking.
pub fn matches_ready_pattern(screen_text: &str, pattern: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }

    let alternatives = split_unescaped_pipes(pattern);
    for alt in alternatives {
        if alt.is_empty() {
            continue;
        }
        if matches_single_pattern(screen_text, &alt) {
            return true;
        }
    }
    false
}

fn matches_single_pattern(screen_text: &str, pattern: &str) -> bool {
    let (anchor_start, anchor_end, tokens) = tokenize_pattern(pattern);
    if tokens.is_empty() {
        return false;
    }

    for raw_line in screen_text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if match_line_tokens(line, &tokens, anchor_start, anchor_end) {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PatternToken {
    Literal(String),
    AnyZeroOrMore, // .*
    AnyOneOrMore,  // .+
}

fn split_unescaped_pipes(pattern: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            cur.push(ch);
            if let Some(next) = chars.next() {
                cur.push(next);
            }
        } else if ch == '|' {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    parts.push(cur);
    parts
}

fn tokenize_pattern(pattern: &str) -> (bool, bool, Vec<PatternToken>) {
    let mut chars: Vec<char> = pattern.chars().collect();
    let mut start = 0usize;
    let mut end = chars.len();

    let anchor_start = if start < end && chars[start] == '^' {
        start += 1;
        true
    } else {
        false
    };

    // Check trailing unescaped `$`.
    let anchor_end = if end > start && chars[end - 1] == '$' {
        let mut backslashes = 0usize;
        let mut k = end - 1;
        while k > start && chars[k - 1] == '\\' {
            backslashes += 1;
            k -= 1;
        }
        if backslashes.is_multiple_of(2) {
            end -= 1;
            true
        } else {
            false
        }
    } else {
        false
    };

    let slice = &mut chars[start..end];
    let mut tokens: Vec<PatternToken> = Vec::new();
    let mut literal = String::new();
    let mut i = 0usize;
    while i < slice.len() {
        let ch = slice[i];
        if ch == '\\' && i + 1 < slice.len() {
            literal.push(slice[i + 1]);
            i += 2;
        } else if ch == '.' && i + 1 < slice.len() && (slice[i + 1] == '*' || slice[i + 1] == '+') {
            if !literal.is_empty() {
                tokens.push(PatternToken::Literal(std::mem::take(&mut literal)));
            }
            if slice[i + 1] == '*' {
                tokens.push(PatternToken::AnyZeroOrMore);
            } else {
                tokens.push(PatternToken::AnyOneOrMore);
            }
            i += 2;
        } else {
            literal.push(ch);
            i += 1;
        }
    }
    if !literal.is_empty() {
        tokens.push(PatternToken::Literal(literal));
    }

    (anchor_start, anchor_end, tokens)
}

fn match_line_tokens(
    line: &str,
    tokens: &[PatternToken],
    anchor_start: bool,
    anchor_end: bool,
) -> bool {
    let line_chars: Vec<char> = line.chars().collect();
    let token_chars: Vec<Option<Vec<char>>> = tokens
        .iter()
        .map(|t| match t {
            PatternToken::Literal(s) => Some(s.chars().collect()),
            PatternToken::AnyZeroOrMore | PatternToken::AnyOneOrMore => None,
        })
        .collect();

    let start_positions: Vec<usize> = if anchor_start {
        vec![0]
    } else {
        (0..=line_chars.len()).collect()
    };

    // DP over (token_idx, char_pos) avoids exponential backtracking on repeated wildcards.
    let n_tok = tokens.len();
    let n_ch = line_chars.len();

    for start_pos in start_positions {
        let mut reachable = vec![false; n_ch + 1];
        reachable[start_pos] = true;

        for (t_idx, tok) in tokens.iter().enumerate() {
            let mut next = vec![false; n_ch + 1];
            match tok {
                PatternToken::Literal(_) => {
                    let lit = token_chars[t_idx].as_ref().expect("literal chars");
                    let lit_len = lit.len();
                    for pos in 0..=n_ch {
                        if reachable[pos]
                            && pos + lit_len <= n_ch
                            && line_chars[pos..pos + lit_len] == lit[..]
                        {
                            next[pos + lit_len] = true;
                        }
                    }
                }
                PatternToken::AnyZeroOrMore => {
                    let mut seen = false;
                    for pos in 0..=n_ch {
                        if reachable[pos] {
                            seen = true;
                        }
                        if seen {
                            next[pos] = true;
                        }
                    }
                }
                PatternToken::AnyOneOrMore => {
                    let mut seen = false;
                    for pos in 0..=n_ch {
                        if seen {
                            next[pos] = true;
                        }
                        if reachable[pos] {
                            seen = true;
                        }
                    }
                }
            }
            reachable = next;
        }

        if anchor_end {
            if reachable[n_ch] {
                return true;
            }
        } else if reachable.iter().any(|&ok| ok) {
            return true;
        }
        let _ = n_tok;
    }

    false
}

fn scan_template_dir(dir: &Path, scope: TemplateScope, out: &mut BTreeMap<String, AgentTemplate>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    // Collect candidates keyed by stem, preferring `.md` over `.json` deterministically.
    let mut candidates: BTreeMap<String, (PathBuf, TemplateFormat)> = BTreeMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let format = match ext.to_ascii_lowercase().as_str() {
            "md" => TemplateFormat::Markdown,
            "json" => TemplateFormat::Json,
            _ => continue,
        };
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if validate_template_name(stem).is_err() {
            continue;
        }

        match candidates.get(stem) {
            Some((_, TemplateFormat::Markdown)) => {}
            _ => {
                candidates.insert(stem.to_owned(), (path, format));
            }
        }
    }

    for (stem, (path, format)) in candidates {
        match load_template_from_path(&path, &stem, scope, format) {
            Ok(mut tpl) => {
                // Keep discovered key aligned with filename stem so `ls` names are directly loadable.
                tpl.name = stem.clone();
                out.insert(stem, tpl);
            }
            Err(err) => {
                eprintln!(
                    "warning: skipping invalid template {}: {err}",
                    path.display()
                );
            }
        }
    }
}

fn load_template_from_path(
    path: &Path,
    stem: &str,
    scope: TemplateScope,
    format: TemplateFormat,
) -> Result<AgentTemplate, CoreError> {
    let raw = fs::read_to_string(path)?;
    match format {
        TemplateFormat::Markdown => parse_markdown_template(&raw, stem, scope, path.to_path_buf()),
        TemplateFormat::Json => parse_json_template(&raw, stem, scope, path.to_path_buf()),
    }
}

fn validate_template(tpl: &AgentTemplate) -> Result<(), CoreError> {
    validate_template_name(&tpl.name)?;

    if let Some(ref cmd) = tpl.command
        && (cmd.is_empty() || cmd[0].trim().is_empty())
    {
        return Err(invalid_template(
            Some(&tpl.source_path),
            "`command` must not be empty",
        ));
    }

    if let Some(ms) = tpl.ready_timeout_ms
        && ms == 0
    {
        return Err(invalid_template(
            Some(&tpl.source_path),
            "`ready_timeout_ms` must be greater than 0",
        ));
    }

    if let Some(ref pat) = tpl.ready_pattern
        && pat.is_empty()
    {
        return Err(invalid_template(
            Some(&tpl.source_path),
            "`ready_pattern` must not be empty",
        ));
    }

    for (k, v) in &tpl.labels {
        validate_label_key(k).map_err(|detail| invalid_template(Some(&tpl.source_path), detail))?;
        validate_label_value(v).map_err(|detail| {
            invalid_template(Some(&tpl.source_path), format!("label {k:?}: {detail}"))
        })?;
    }

    Ok(())
}

fn split_frontmatter<'a>(
    input: &'a str,
    source_path: &Path,
) -> Result<(Option<&'a str>, &'a str), CoreError> {
    let mut lines = input.split('\n');
    let Some(first_line) = lines.next() else {
        return Ok((None, ""));
    };
    if first_line.trim_end() != "---" {
        return Ok((None, input));
    }

    let after_open = &input[first_line.len()..];
    let after_open = after_open.strip_prefix('\n').unwrap_or("");

    let mut offset = 0usize;
    for line in after_open.split('\n') {
        if line.trim_end() == "---" {
            let fm = &after_open[..offset];
            let body_start = offset + line.len();
            let rest = &after_open[body_start..];
            let body = rest.strip_prefix('\n').unwrap_or(rest);
            return Ok((Some(fm), body));
        }
        offset += line.len() + 1;
    }

    Err(invalid_template(
        Some(source_path),
        "unterminated YAML frontmatter (missing closing `---`)",
    ))
}

fn strip_unquoted_comment(raw: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = raw.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            continue;
        }
        match b {
            b'"' => in_double = true,
            b'\'' => in_single = true,
            b'#' if idx == 0 || bytes[idx - 1].is_ascii_whitespace() => {
                return &raw[..idx];
            }
            _ => {}
        }
    }
    raw
}

fn parse_scalar(raw: &str, source_path: &Path, line_no: usize) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"') {
        let Some(content) = inner.strip_suffix('"') else {
            return Err(invalid_template(
                Some(source_path),
                format!("line {line_no}: unterminated double-quoted string"),
            ));
        };
        let mut out = String::with_capacity(content.len());
        let mut chars = content.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => {
                        return Err(invalid_template(
                            Some(source_path),
                            format!("line {line_no}: trailing backslash in double-quoted string"),
                        ));
                    }
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }

    if let Some(inner) = trimmed.strip_prefix('\'') {
        let Some(content) = inner.strip_suffix('\'') else {
            return Err(invalid_template(
                Some(source_path),
                format!("line {line_no}: unterminated single-quoted string"),
            ));
        };
        return Ok(content.replace("''", "'"));
    }

    Ok(trimmed.to_owned())
}

fn parse_inline_list(
    raw: &str,
    source_path: &Path,
    line_no: usize,
) -> Result<Vec<String>, CoreError> {
    let inner = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| {
            invalid_template(
                Some(source_path),
                format!("line {line_no}: malformed inline list (missing closing `]`)"),
            )
        })?
        .trim();

    if inner.is_empty() {
        return Ok(Vec::new());
    }

    let parts = split_top_level(inner, ',', source_path, line_no)?;
    let mut items = Vec::with_capacity(parts.len());
    for part in parts {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        items.push(parse_scalar(trimmed, source_path, line_no)?);
    }
    Ok(items)
}

fn parse_inline_map(
    raw: &str,
    source_path: &Path,
    line_no: usize,
    out: &mut BTreeMap<String, String>,
) -> Result<(), CoreError> {
    let inner = raw
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(|| {
            invalid_template(
                Some(source_path),
                format!("line {line_no}: malformed inline map (missing closing `}}`)"),
            )
        })?
        .trim();

    if inner.is_empty() {
        return Ok(());
    }

    let entries = split_top_level(inner, ',', source_path, line_no)?;
    for entry in entries {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k_raw, v_raw)) = split_key_value_outside_quotes(trimmed) else {
            return Err(invalid_template(
                Some(source_path),
                format!("line {line_no}: expected `key: value` inside inline labels map"),
            ));
        };
        let k = parse_scalar(k_raw.trim(), source_path, line_no)?;
        let v = parse_scalar(v_raw.trim(), source_path, line_no)?;
        out.insert(k, v);
    }
    Ok(())
}

fn parse_block_list(
    block: &[(usize, &str)],
    source_path: &Path,
    key: &str,
) -> Result<Vec<String>, CoreError> {
    let mut items = Vec::with_capacity(block.len());
    for &(line_no, line) in block {
        let cleaned = strip_unquoted_comment(line).trim();
        let Some(rest) = cleaned.strip_prefix('-') else {
            return Err(invalid_template(
                Some(source_path),
                format!("line {line_no}: `{key}` block items must start with `- `"),
            ));
        };
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return Err(invalid_template(
                Some(source_path),
                format!("line {line_no}: `{key}` block items must start with `- `"),
            ));
        }
        items.push(parse_scalar(rest.trim(), source_path, line_no)?);
    }
    Ok(items)
}

fn parse_block_labels(
    block: &[(usize, &str)],
    source_path: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), CoreError> {
    for &(line_no, line) in block {
        let cleaned = strip_unquoted_comment(line).trim();
        if let Some(rest) = cleaned.strip_prefix('-') {
            let item = parse_scalar(rest.trim(), source_path, line_no)?;
            let (k, v) = parse_label_kv(&item).map_err(|detail| {
                invalid_template(Some(source_path), format!("line {line_no}: {detail}"))
            })?;
            out.insert(k, v);
        } else if let Some((k_raw, v_raw)) = split_key_value_outside_quotes(cleaned) {
            let k = parse_scalar(k_raw.trim(), source_path, line_no)?;
            let v = parse_scalar(v_raw.trim(), source_path, line_no)?;
            out.insert(k, v);
        } else {
            return Err(invalid_template(
                Some(source_path),
                format!("line {line_no}: `labels` entry must be `key: value` or `- key=value`"),
            ));
        }
    }
    Ok(())
}

fn split_top_level<'a>(
    input: &'a str,
    delimiter: char,
    source_path: &Path,
    line_no: usize,
) -> Result<Vec<&'a str>, CoreError> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            c if c == delimiter => {
                parts.push(&input[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    if in_single || in_double {
        return Err(invalid_template(
            Some(source_path),
            format!("line {line_no}: unterminated quoted string in inline collection"),
        ));
    }
    parts.push(&input[start..]);
    Ok(parts)
}

fn split_key_value_outside_quotes(input: &str) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            ':' => return Some((&input[..idx], &input[idx + 1..])),
            _ => {}
        }
    }
    None
}

fn sanitize_label_value(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if out.chars().count() >= MAX_LABEL_VALUE_LEN {
            break;
        }
        if ch.is_control() || ch == '\0' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

fn invalid_template(path: Option<&Path>, detail: impl Into<String>) -> CoreError {
    CoreError::InvalidTemplate {
        path: path.map(Path::to_path_buf),
        detail: detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statefile::test_support::TempDir;

    #[test]
    fn template_name_validation_rejects_traversal_and_unsafe_chars() {
        for valid in [
            "review",
            "code-review",
            "rust_fix.v1",
            "A1-b2_c3.d4",
            "0-init",
        ] {
            assert!(
                validate_template_name(valid).is_ok(),
                "expected valid template name: {valid:?}"
            );
        }

        for invalid in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "a/../b",
            "foo..bar",
            "dir/name",
            "dir\\name",
            "has space",
            "bad\0null",
            &"a".repeat(MAX_TEMPLATE_NAME_LEN + 1),
        ] {
            assert!(
                matches!(
                    validate_template_name(invalid),
                    Err(CoreError::UnsafeTemplateName { .. })
                ),
                "expected UnsafeTemplateName for {invalid:?}"
            );
        }
    }

    #[test]
    fn parse_markdown_frontmatter_full_features_and_quoted_values() {
        let raw = r#"---
name: rust-reviewer
description: "Reviews Rust PRs: safety & tests"
agent: claude
command:
  - /usr/local/bin/claude
  - --dangerously-skip-permissions
args: ["--model", 'opus-4'] # inline comment
cwd: "./crates"
labels:
  role: reviewer
  tier: "gold"
first_message_mode: stdin
ready_timeout_ms: 4500
ready_pattern: "^READY> |waiting$"
---

You are a meticulous Rust reviewer.
Focus on ownership, error handling, and tests.
"#;

        let tpl = parse_markdown_template(
            raw,
            "fallback",
            TemplateScope::Project,
            PathBuf::from("/repo/.wells/templates/rust-reviewer.md"),
        )
        .expect("parse valid markdown template");

        assert_eq!(tpl.name, "rust-reviewer");
        assert_eq!(tpl.scope, TemplateScope::Project);
        assert_eq!(tpl.format, TemplateFormat::Markdown);
        assert_eq!(
            tpl.description.as_deref(),
            Some("Reviews Rust PRs: safety & tests")
        );
        assert_eq!(tpl.agent, Some(AgentKind::Claude));
        assert_eq!(
            tpl.command,
            Some(vec![
                "/usr/local/bin/claude".to_owned(),
                "--dangerously-skip-permissions".to_owned(),
            ])
        );
        assert_eq!(tpl.args, vec!["--model".to_owned(), "opus-4".to_owned()]);
        assert_eq!(tpl.cwd.as_deref(), Some("./crates"));
        assert_eq!(tpl.labels.get("role").map(String::as_str), Some("reviewer"));
        assert_eq!(tpl.labels.get("tier").map(String::as_str), Some("gold"));
        assert_eq!(tpl.first_message_mode, FirstMessageMode::Stdin);
        assert_eq!(tpl.ready_timeout_ms, Some(4500));
        assert_eq!(tpl.ready_pattern.as_deref(), Some("^READY> |waiting$"));
        assert_eq!(
            tpl.body,
            "You are a meticulous Rust reviewer.\nFocus on ownership, error handling, and tests."
        );
    }

    #[test]
    fn parse_markdown_supports_inline_labels_and_plain_body_without_frontmatter() {
        let inline =
            "---\nagent: codex\nlabels: { env: ci, team: core }\n---\nFix failing tests.\n";
        let tpl = parse_markdown_template(
            inline,
            "ci-fix",
            TemplateScope::Personal,
            PathBuf::from("/home/.config/wells/templates/ci-fix.md"),
        )
        .expect("inline labels map");
        assert_eq!(tpl.name, "ci-fix");
        assert_eq!(tpl.agent, Some(AgentKind::Codex));
        assert_eq!(tpl.first_message_mode, FirstMessageMode::Arg);
        assert_eq!(tpl.labels.get("env").map(String::as_str), Some("ci"));
        assert_eq!(tpl.labels.get("team").map(String::as_str), Some("core"));
        assert_eq!(tpl.body, "Fix failing tests.");

        let plain = "Just a plain markdown prompt without frontmatter.\n";
        let plain_tpl = parse_markdown_template(
            plain,
            "plain",
            TemplateScope::Personal,
            PathBuf::from("/tmp/plain.md"),
        )
        .expect("plain markdown template");
        assert_eq!(plain_tpl.name, "plain");
        assert_eq!(plain_tpl.first_message_mode, FirstMessageMode::Arg);
        assert_eq!(
            plain_tpl.body,
            "Just a plain markdown prompt without frontmatter."
        );
    }

    #[test]
    fn parse_markdown_rejects_malformed_frontmatter() {
        let bad_cases = [
            // Unclosed frontmatter
            "---\nagent: claude\nbody without closing delimiter",
            // Missing colon
            "---\nnot_a_kv_pair\n---\nbody",
            // Unknown field
            "---\nunknown_key: 123\n---\nbody",
            // Invalid mode
            "---\nfirst_message_mode: webhook\n---\nbody",
            // Non-numeric timeout
            "---\nready_timeout_ms: fast\n---\nbody",
            // Zero timeout
            "---\nready_timeout_ms: 0\n---\nbody",
            // Empty ready_pattern
            "---\nready_pattern: \"\"\n---\nbody",
            // Path traversal inside frontmatter name
            "---\nname: ../pwn\n---\nbody",
            // Unterminated quote
            "---\ndescription: \"unterminated\n---\nbody",
            // Invalid label key
            "---\nlabels:\n  \"bad key!\": val\n---\nbody",
        ];

        for raw in bad_cases {
            let res = parse_markdown_template(
                raw,
                "bad",
                TemplateScope::Project,
                PathBuf::from("/tmp/bad.md"),
            );
            assert!(
                res.is_err(),
                "expected parse error for malformed frontmatter:\n{raw}"
            );
        }
    }

    #[test]
    fn parse_json_template_valid_and_invalid() {
        let raw = r#"{
            "description": "JSON template",
            "agent": "gemini",
            "command": ["/usr/bin/env", "gemini"],
            "args": ["--sandbox"],
            "labels": { "kind": "audit" },
            "first_message_mode": "stdin",
            "ready_timeout_ms": 2500,
            "ready_pattern": "READY",
            "prompt": "Audit security boundaries."
        }"#;

        let tpl = parse_json_template(
            raw,
            "sec-audit",
            TemplateScope::Personal,
            PathBuf::from("/tmp/sec-audit.json"),
        )
        .expect("parse valid json template");
        assert_eq!(tpl.name, "sec-audit");
        assert_eq!(tpl.format, TemplateFormat::Json);
        assert_eq!(tpl.agent, Some(AgentKind::Gemini));
        assert_eq!(
            tpl.command,
            Some(vec!["/usr/bin/env".to_owned(), "gemini".to_owned()])
        );
        assert_eq!(tpl.args, vec!["--sandbox".to_owned()]);
        assert_eq!(tpl.first_message_mode, FirstMessageMode::Stdin);
        assert_eq!(tpl.ready_timeout_ms, Some(2500));
        assert_eq!(tpl.ready_pattern.as_deref(), Some("READY"));
        assert_eq!(tpl.body, "Audit security boundaries.");

        // Unknown field rejected via deny_unknown_fields.
        let bad = r#"{"bogus": 1}"#;
        assert!(
            parse_json_template(
                bad,
                "bad",
                TemplateScope::Personal,
                PathBuf::from("bad.json")
            )
            .is_err()
        );
    }

    #[test]
    fn project_templates_override_personal_and_report_shadowing() {
        let root = TempDir::new("tpl-scope");
        let personal_dir = root.path().join("personal");
        let project_cwd = root.path().join("repo");
        let project_dir = project_templates_dir(&project_cwd);
        fs::create_dir_all(&personal_dir).expect("create personal dir");
        fs::create_dir_all(&project_dir).expect("create project dir");

        // Personal templates: `shared` (shadowed) and `personal-only`.
        fs::write(
            personal_dir.join("shared.md"),
            "---\ndescription: personal shared\nagent: claude\n---\nPersonal prompt",
        )
        .expect("write personal shared");
        fs::write(
            personal_dir.join("personal-only.json"),
            r#"{"description":"only personal","agent":"codex","body":"Personal task"}"#,
        )
        .expect("write personal only");

        // Project templates: `shared` (overrides personal!) and `project-only`.
        fs::write(
            project_dir.join("shared.md"),
            "---\ndescription: project shared\nagent: gemini\nfirst_message_mode: stdin\n---\nProject prompt",
        )
        .expect("write project shared");
        fs::write(
            project_dir.join("project-only.md"),
            "---\ndescription: only project\n---\nProject only prompt",
        )
        .expect("write project only");

        let listed = discover_templates(&project_cwd, Some(&personal_dir));
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].name, "personal-only");
        assert_eq!(listed[0].scope, TemplateScope::Personal);
        assert!(!listed[0].shadows_personal);

        assert_eq!(listed[1].name, "project-only");
        assert_eq!(listed[1].scope, TemplateScope::Project);
        assert!(!listed[1].shadows_personal);

        assert_eq!(listed[2].name, "shared");
        assert_eq!(listed[2].scope, TemplateScope::Project);
        assert!(listed[2].shadows_personal);
        assert_eq!(listed[2].description.as_deref(), Some("project shared"));
        assert_eq!(listed[2].first_message_mode, FirstMessageMode::Stdin);

        let loaded_shared =
            load_template("shared", &project_cwd, Some(&personal_dir)).expect("load shared");
        assert_eq!(loaded_shared.scope, TemplateScope::Project);
        assert_eq!(loaded_shared.agent, Some(AgentKind::Gemini));
        assert_eq!(loaded_shared.body, "Project prompt");

        let loaded_personal = load_template("personal-only", &project_cwd, Some(&personal_dir))
            .expect("load personal-only");
        assert_eq!(loaded_personal.scope, TemplateScope::Personal);
        assert_eq!(loaded_personal.format, TemplateFormat::Json);

        // Missing template returns TemplateNotFound; traversal returns UnsafeTemplateName.
        assert!(matches!(
            load_template("does-not-exist", &project_cwd, Some(&personal_dir)),
            Err(CoreError::TemplateNotFound { .. })
        ));
        assert!(matches!(
            load_template("../personal/shared", &project_cwd, Some(&personal_dir)),
            Err(CoreError::UnsafeTemplateName { .. })
        ));
    }

    #[test]
    fn render_template_preview_covers_arg_and_stdin_modes_and_body_task_combinations() {
        let base_tpl = AgentTemplate {
            name: "review".to_owned(),
            scope: TemplateScope::Project,
            format: TemplateFormat::Markdown,
            source_path: PathBuf::from("/repo/.wells/templates/review.md"),
            description: Some("Code review".to_owned()),
            agent: Some(AgentKind::Claude),
            command: None,
            args: vec!["--print".to_owned()],
            cwd: Some("/repo".to_owned()),
            labels: BTreeMap::from([("role".to_owned(), "reviewer".to_owned())]),
            first_message_mode: FirstMessageMode::Arg,
            ready_timeout_ms: None,
            ready_pattern: None,
            body: "Check invariants.".to_owned(),
        };

        // 1. Arg mode: body + task -> appended as final positional arg.
        let p1 = render_template_preview(&base_tpl, Some("Review PR #42"));
        assert_eq!(p1.agent_kind, AgentKind::Claude);
        assert_eq!(p1.base_command, vec!["claude", "--print"]);
        assert_eq!(
            p1.command,
            vec!["claude", "--print", "Check invariants.\n\nReview PR #42"]
        );
        assert_eq!(
            p1.composed_message.as_deref(),
            Some("Check invariants.\n\nReview PR #42")
        );
        assert_eq!(
            p1.labels.get(LABEL_TEMPLATE).map(String::as_str),
            Some("review")
        );
        assert_eq!(p1.labels.get("role").map(String::as_str), Some("reviewer"));

        // 2. Arg mode: body only.
        let p2 = render_template_preview(&base_tpl, None);
        assert_eq!(p2.command, vec!["claude", "--print", "Check invariants."]);

        // 3. Arg mode: empty body + task only.
        let mut task_only = base_tpl.clone();
        task_only.body.clear();
        let p3 = render_template_preview(&task_only, Some("Only runtime task"));
        assert_eq!(p3.command, vec!["claude", "--print", "Only runtime task"]);

        // 4. Arg mode: empty body + no task -> no extra arg pushed.
        let p4 = render_template_preview(&task_only, Some("   "));
        assert_eq!(p4.command, vec!["claude", "--print"]);
        assert_eq!(p4.composed_message, None);

        // 5. Stdin mode: command does NOT receive composed message as positional arg!
        let mut stdin_tpl = base_tpl.clone();
        stdin_tpl.first_message_mode = FirstMessageMode::Stdin;
        stdin_tpl.ready_timeout_ms = Some(3000);
        stdin_tpl.ready_pattern = Some("READY".to_owned());
        let p5 = render_template_preview(&stdin_tpl, Some("Run suite"));
        assert_eq!(p5.command, vec!["claude", "--print"]);
        assert_eq!(
            p5.composed_message.as_deref(),
            Some("Check invariants.\n\nRun suite")
        );
        assert_eq!(p5.ready_timeout_ms, 3000);
        assert_eq!(p5.ready_pattern.as_deref(), Some("READY"));
    }

    #[test]
    fn matches_ready_pattern_handles_substrings_anchors_alternation_wildcards_and_escapes() {
        let screen = "Booting agent v1.2...\nREADY> waiting for input\n$ ";
        assert!(matches_ready_pattern(screen, "READY>"));
        assert!(matches_ready_pattern(screen, "^READY>"));
        assert!(matches_ready_pattern(screen, "for input$"));
        assert!(matches_ready_pattern(screen, "^READY>.*input$"));
        assert!(matches_ready_pattern(screen, "NOPE|READY>"));
        assert!(matches_ready_pattern(screen, "v1\\.2"));
        assert!(matches_ready_pattern(screen, "agent .+\\.2"));

        assert!(!matches_ready_pattern(screen, ""));
        assert!(!matches_ready_pattern(screen, "^waiting"));
        assert!(!matches_ready_pattern(screen, "Booting$"));
        assert!(!matches_ready_pattern(screen, "v1\\.9"));
        assert!(!matches_ready_pattern("silent output", "READY"));
    }

    #[test]
    fn first_message_outcome_labels_and_failure_flags() {
        let ok_arg = FirstMessageOutcome::passed_as_arg();
        assert!(ok_arg.sent);
        assert!(!ok_arg.is_failure());
        let arg_labels = ok_arg.to_labels();
        assert_eq!(arg_labels[LABEL_FIRST_MESSAGE_MODE], "arg");
        assert_eq!(arg_labels[LABEL_FIRST_MESSAGE_STATUS], "passed_as_arg");

        let timed_out = FirstMessageOutcome::timed_out(400, Some("READY"));
        assert!(!timed_out.sent);
        assert!(timed_out.is_failure());
        assert_eq!(timed_out.status, FirstMessageStatus::TimedOut);
        let to_labels = timed_out.to_labels();
        assert_eq!(to_labels[LABEL_FIRST_MESSAGE_MODE], "stdin");
        assert_eq!(to_labels[LABEL_FIRST_MESSAGE_STATUS], "timed_out");
        assert!(to_labels[LABEL_FIRST_MESSAGE_DETAIL].contains("400ms"));
        assert!(validate_label_value(&to_labels[LABEL_FIRST_MESSAGE_DETAIL]).is_ok());

        // Control chars and overly long details are sanitized to stay valid labels.
        let long_err = format!("bad\nline\t{}", "x".repeat(400));
        let failed = FirstMessageOutcome::send_failed(long_err);
        let fail_labels = failed.to_labels();
        assert!(validate_label_value(&fail_labels[LABEL_FIRST_MESSAGE_DETAIL]).is_ok());
    }
}

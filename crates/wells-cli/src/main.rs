mod attach;
mod attention;
mod collab;
mod desktop;
mod desktop_capture;
mod desktop_output;
mod discover;
#[cfg(test)]
mod doc_lint;
mod extensions;
mod files;
mod hooks;
mod jira;
mod launchd;
mod logs;
mod machine;
mod machine_install;
mod mcp;
mod member_spawn;
mod messaging;
mod migrate;
mod provider_history;
mod quota;
mod recovery;
mod session_view;
mod skill;
mod supervision;
mod team;
mod team_revive;
mod templates;
mod transport;
mod update;
mod workflow;

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use serde_json::json;
use tokio::signal::unix::{SignalKind, signal};
use wells_core::{
    AgentAdapter, AgentRegistry, CoreError, DEFAULT_KILL_GRACE_MS, DEFAULT_RPC_TIMEOUT,
    DEFAULT_STOP_TIMEOUT, DEFAULT_WAIT_CONDITIONS, DaemonClient, DaemonServer, RuntimePaths,
    check_daemon_version, ensure_running, format_version_warning, parse_command_tokens,
    parse_label_kv, probe_daemon, stop_daemon, validate_label_key,
};
use wells_protocol::{
    AgentKind, AgentState, DaemonEvent, DeliveryStatus, EventsNotification, EventsSubscribeParams,
    PROTOCOL_VERSION, ProcessState, ServerStatusResult, SessionDeliverCancelParams,
    SessionDeliverParams, SessionId, SessionInfo, SessionKillParams, SessionLabelParams,
    SessionListParams, SessionParentNotifyParams, SessionPreserveParams, SessionReadParams,
    SessionRecoverParams, SessionRemoveParams, SessionReportParams, SessionSendParams,
    SessionSpawnParams, SessionSuperviseCancelParams, SessionUpdateMetaParams, SessionWaitParams,
    TeamRole, WaitCondition, error_code,
};

/// Standard POSIX exit code returned by `wells wait` when `--timeout` elapses.
const EXIT_CODE_TIMEOUT: u8 = 124;

/// `wells` — macOS-first persistent terminal runtime for AI coding agents.
#[derive(Debug, Parser)]
#[command(name = "wells", version = wells_core::BINARY_VERSION, about)]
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

    /// Spawn a managed PTY session (foreground by default, or detached with --bg).
    Run {
        /// Run the session in the background and print its ID immediately.
        #[arg(long)]
        bg: bool,

        /// Optional human-readable unique name for the session.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,

        /// Working directory for the spawned process.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Extra environment variables in KEY=VALUE format (repeatable).
        #[arg(long = "env", short = 'e', value_name = "K=V")]
        env: Vec<String>,

        /// Initial terminal width in columns (default 120).
        #[arg(long)]
        cols: Option<u16>,

        /// Initial terminal height in rows (default 36).
        #[arg(long)]
        rows: Option<u16>,

        /// Explicit coding-agent kind (agy, claude, codex, grok, gemini, cursor, opencode, shell, or custom).
        #[arg(long, value_name = "KIND")]
        agent: Option<AgentKind>,

        /// Human-readable team name (also populates team_id if --team-id is omitted).
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,

        /// Explicit team identifier grouping collaborating sessions.
        #[arg(long, value_name = "ID")]
        team_id: Option<String>,

        /// Team collaboration role (solo, lead, worker).
        #[arg(long, value_name = "ROLE")]
        role: Option<TeamRole>,

        /// Explicit parent session ID (overrides $WELLS_SESSION_ID inheritance).
        #[arg(long, value_name = "SESSION_ID")]
        parent: Option<String>,

        /// Disable automatic parent session inheritance from $WELLS_SESSION_ID.
        #[arg(long)]
        no_parent: bool,

        /// Short summary of the session's current task.
        #[arg(long, value_name = "SUMMARY")]
        task: Option<String>,

        /// Initial vendor-native agent session/conversation hash.
        #[arg(long, value_name = "HASH")]
        session_hash: Option<String>,

        /// Attach `KEY=VALUE` labels to the session (repeatable).
        #[arg(long = "label", short = 'l', value_name = "K=V")]
        labels: Vec<String>,

        /// Opt this session into explicit preservation across daemon restarts and crashes (F39).
        #[arg(long)]
        preserve: bool,

        /// Explicit trusted resume command for crash/restart recovery (implies --preserve).
        #[arg(long, value_name = "CMD")]
        resume_cmd: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,

        /// Command and arguments to execute (defaults to $SHELL).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// List managed sessions.
    Ls {
        /// Only show currently running sessions (omit exited sessions).
        #[arg(long)]
        running: bool,

        /// Filter sessions by label (`KEY=VALUE` for exact match, or `KEY` for key existence; repeatable).
        #[arg(long = "label", short = 'l', value_name = "K[=V]")]
        labels: Vec<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Show one session, including whether its first message was delivered.
    Get {
        /// Session short address (e.g., t1), name, exact ID, or unique ID prefix (optionally `<machine>:<target>`).
        target: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Set or remove key=value labels on a session.
    Label {
        /// Session short address (e.g., t1), name, exact ID, or unique ID prefix (optionally `<machine>:<target>`).
        target: String,

        /// Set a label in KEY=VALUE format (repeatable).
        #[arg(long = "set", value_name = "K=V")]
        set: Vec<String>,

        /// Remove a label key (repeatable).
        #[arg(long = "rm", value_name = "KEY")]
        rm: Vec<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,

        /// Optional positional action (`set K=V...` or `rm KEY...`) as an alternative to `--set`/`--rm`.
        #[arg(value_name = "ACTION_ARGS")]
        extra: Vec<String>,
    },

    /// Read rendered VT100 output (or raw ring-buffer bytes) from a session.
    Read {
        /// Session name, exact ID, or unique ID prefix.
        target: String,

        /// Maximum number of trailing lines to return.
        #[arg(long, short = 'n', value_name = "N")]
        lines: Option<usize>,

        /// Return raw PTY output bytes from the ring buffer instead of VT100-rendered text.
        #[arg(long)]
        raw: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Send text and/or named special keys to a running session's PTY stdin.
    Send {
        /// Session name, exact ID, or unique ID prefix.
        target: String,

        /// Optional UTF-8 text to write to the session's PTY stdin.
        text: Option<String>,

        /// Do not append a carriage return (\r) after TEXT.
        #[arg(long)]
        no_enter: bool,

        /// Named special keys to send (repeatable or comma-separated, e.g. ctrl-c, up,enter).
        #[arg(long = "keys", value_name = "KEY", value_delimiter = ',')]
        keys: Vec<String>,

        /// Type TEXT as-is even when called from a Wells session (no `<wells from=...>` envelope, no draft wait).
        #[arg(long)]
        raw: bool,

        /// Message being answered; only for `collab:<id>` targets.
        #[arg(long, value_name = "MSG_ID")]
        re: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Deliver an automated message with draft protection, blocked guard, FIFO queueing, and deduplication.
    Deliver {
        /// Session short address (e.g., t1), name, exact ID, or unique ID prefix (optionally `<machine>:<target>`).
        target: String,

        /// UTF-8 message text to deliver to the session's PTY stdin.
        text: String,

        /// Do not append a carriage return (\r) after TEXT.
        #[arg(long)]
        no_enter: bool,

        /// Maximum time in milliseconds to wait while user is actively typing (0 = non-blocking queue).
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,

        /// Explicit draft hold window in milliseconds (default: max(1500, draft_wait_secs in <state_dir>/config.toml, 60 s)).
        #[arg(long, value_name = "MS")]
        quiet_ms: Option<u64>,

        /// Optional deduplication key; duplicate queued or delivered keys return `duplicate_ignored`.
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,

        /// Explicitly allow delivery while session is in `blocked` (`Needs You`) state.
        #[arg(long)]
        allow_while_blocked: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Cancel one or all queued managed deliveries for a session.
    DeliverCancel {
        /// Session short address (e.g., t1), name, exact ID, or unique ID prefix (optionally `<machine>:<target>`).
        target: String,

        /// Optional specific queued delivery ID to cancel; omit to cancel all queued deliveries.
        #[arg(long, value_name = "ID")]
        delivery_id: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Report out-of-band semantic agent status (for detached hooks without a TTY).
    Report {
        /// Session name, exact ID, or unique ID prefix (defaults to $WELLS_SESSION_ID).
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,

        /// Semantic agent state (idle, working, blocked/needs_you, done, error).
        #[arg(long, value_name = "STATE")]
        state: AgentState,

        /// Optional reporting app identifier (e.g., claude, codex).
        #[arg(long, value_name = "APP")]
        app: Option<String>,

        /// Optional human-readable status message.
        #[arg(long, value_name = "MSG")]
        message: Option<String>,

        /// Optional vendor-native session/conversation hash to bind on the session.
        #[arg(long, value_name = "HASH")]
        session_hash: Option<String>,

        /// Optional short summary of the current task.
        #[arg(long, value_name = "SUMMARY")]
        task: Option<String>,

        /// Optional suggested quick-reply choice (repeatable, e.g. --choice y --choice n).
        #[arg(long = "choice", value_name = "OPT")]
        choices: Vec<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// List live sessions waiting for human input or approval, sorted oldest-first.
    Attention {
        /// Filter attention items to a specific team ID or team name.
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,

        /// Output machine-readable JSON array.
        #[arg(long)]
        json: bool,
    },

    /// Send a quick reply to a blocked session and transition its state back to working.
    Reply {
        /// Session name, exact ID, or unique ID prefix (optionally prefixed with `<machine>:`).
        target: String,

        /// Reply text to send to the session's PTY stdin.
        text: String,

        /// Do not append a carriage return (\r) after TEXT.
        #[arg(long)]
        no_enter: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Stream real-time daemon lifecycle and status events.
    Events {
        /// Filter events to a single session name, exact ID, or unique ID prefix.
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,

        /// Output machine-readable NDJSON (one event JSON object per line).
        #[arg(long)]
        json: bool,
    },

    /// Block until a session reaches one of the target states or exits.
    Wait {
        /// Session name, exact ID, or unique ID prefix.
        target: String,

        /// Target wait conditions (repeatable or comma-separated; defaults to blocked,done,error,exited).
        #[arg(long = "state", value_name = "STATE", value_delimiter = ',')]
        states: Vec<WaitCondition>,

        /// Optional timeout in seconds (e.g., 5 or 0.5). Exits with code 124 on timeout.
        #[arg(long, value_name = "SECS")]
        timeout: Option<f64>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Supervise child jobs (exit codes, output conditions, timed reports, verifiable interrupts).
    ///
    /// Exit codes: 0=completed, 1=child failed, 2=needs_you/blocked, 3=output_matched, 124=timed_out, 130=interrupted.
    Supervise {
        /// Explicit child targets (short addresses, names, IDs, or unique prefixes). Omit to supervise all children of --parent / $WELLS_SESSION_ID.
        #[arg(value_name = "TARGET")]
        targets: Vec<String>,

        /// Parent session target (used to expand all child jobs when TARGETs are omitted, or to configure parent notifications).
        #[arg(long, value_name = "PARENT")]
        parent: Option<String>,

        /// Resolve as soon as any watched child matches (default waits for all children).
        #[arg(long)]
        any: bool,

        /// Watched conditions (repeatable or comma-separated; defaults to exited,blocked,done,error).
        #[arg(long = "state", value_name = "STATE", value_delimiter = ',')]
        states: Vec<WaitCondition>,

        /// Trigger immediately when any watched child prints a line containing TEXT.
        #[arg(long = "match", value_name = "TEXT", conflicts_with = "match_regex")]
        match_text: Option<String>,

        /// Trigger immediately when any watched child output matches REGEX.
        #[arg(
            long = "match-regex",
            value_name = "REGEX",
            conflicts_with = "match_text"
        )]
        match_regex: Option<String>,

        /// Evaluate --match / --match-regex against raw PTY ring-buffer bytes instead of VT100 plain text.
        #[arg(long)]
        raw: bool,

        /// Supervision deadline in milliseconds (exits with code 124 on timeout).
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,

        /// Periodic timed progress report interval in milliseconds.
        #[arg(long, value_name = "MS")]
        report_interval_ms: Option<u64>,

        /// Terminate still-running children via killpg when --timeout-ms elapses and return verified proof.
        #[arg(long)]
        interrupt_on_timeout: bool,

        /// Grace period in milliseconds between SIGTERM and SIGKILL during child interrupt.
        #[arg(long, value_name = "MS")]
        interrupt_grace_ms: Option<u64>,

        /// Escalate immediately to SIGKILL during interrupt without waiting for SIGTERM grace.
        #[arg(long)]
        force_interrupt: bool,

        /// On SIGINT, cancel supervision without terminating watched child processes.
        #[arg(long)]
        no_interrupt_on_cancel: bool,

        /// Enable draft-safe parent notifications on the resolved parent session before waiting.
        #[arg(long, conflicts_with = "no_notify_parent")]
        notify_parent: bool,

        /// Disable automatic parent notifications on the resolved parent session before waiting.
        #[arg(long, conflicts_with = "notify_parent")]
        no_notify_parent: bool,

        /// Optional client-chosen supervision ID (for targeted `wells supervise-cancel --id`).
        #[arg(long = "id", value_name = "SUPERVISION_ID")]
        supervision_id: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Cancel one or all active supervisions, optionally terminating watched children with verification.
    SuperviseCancel {
        /// Specific supervision ID to cancel; omit to cancel all active supervisions.
        #[arg(long = "id", value_name = "SUPERVISION_ID")]
        supervision_id: Option<String>,

        /// Terminate still-running watched children via killpg and return verifiable proof.
        #[arg(long)]
        interrupt: bool,

        /// Grace period in milliseconds between SIGTERM and SIGKILL.
        #[arg(long, value_name = "MS")]
        grace_ms: Option<u64>,

        /// Skip SIGTERM grace period and send SIGKILL immediately.
        #[arg(long)]
        force: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Query or toggle draft-safe parent notifications for child exit / Needs You events.
    ParentNotify {
        /// Parent session short address, name, exact ID, or unique prefix (defaults to $WELLS_SESSION_ID).
        target: Option<String>,

        /// Enable draft-safe parent notifications.
        #[arg(long, conflicts_with = "off")]
        on: bool,

        /// Disable parent notifications (zero bytes injected into parent PTY on child events).
        #[arg(long, conflicts_with = "on")]
        off: bool,

        /// Override draft inactivity window in milliseconds for parent notifications.
        #[arg(long, value_name = "MS")]
        quiet_ms: Option<u64>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Mark or query explicit preservation opt-in and trusted recovery command for a session (F39).
    Preserve {
        /// Session short address (e.g., t1), name, exact ID, or unique ID prefix (optionally `<machine>:<target>`).
        target: String,

        /// Enable explicit preservation for crash/restart recovery.
        #[arg(long, conflicts_with = "off")]
        on: bool,

        /// Disable preservation for this session.
        #[arg(long, conflicts_with = "on")]
        off: bool,

        /// Explicit user-configured recovery command (implies --on unless --off is specified).
        #[arg(long, value_name = "CMD", conflicts_with = "clear_resume_cmd")]
        resume_cmd: Option<String>,

        /// Clear any previously configured explicit recovery command.
        #[arg(long)]
        clear_resume_cmd: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Recover explicitly preserved sessions after daemon crash or restart (F39).
    Recover {
        /// Evaluate recovery plans, trust checks, and stale-directory fallbacks without spawning.
        #[arg(long)]
        dry_run: bool,

        /// Recover only a specific persisted session (name, exact ID, or unique prefix).
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,

        /// Allow recovering preserved sessions that exited cleanly before shutdown (manually killed sessions remain excluded).
        #[arg(long)]
        include_exited: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Attach interactively to a running session's terminal (detach with Ctrl+\).
    Attach {
        /// Session name, exact ID, or unique ID prefix.
        target: String,

        /// Key combination used to detach without stopping the session (default: ctrl-\).
        #[arg(long, value_name = "KEY", default_value = attach::DEFAULT_DETACH_KEY)]
        detach_key: String,
    },

    /// Terminate a running session's process group (SIGTERM -> grace -> SIGKILL).
    Kill {
        /// Session name, exact ID, or unique ID prefix.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        target: Option<String>,

        /// Terminate every running session on the local daemon.
        #[arg(long)]
        all: bool,

        /// Grace period in milliseconds between SIGTERM and SIGKILL (default 2000).
        #[arg(long, value_name = "MS")]
        grace_ms: Option<u64>,

        /// Skip SIGTERM grace period and send SIGKILL immediately.
        #[arg(long)]
        force: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Remove an exited session from the daemon registry (or kill and remove with --force).
    Rm {
        /// Session name, exact ID, or unique ID prefix.
        target: String,

        /// Terminate the session first if it is still running.
        #[arg(long)]
        force: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Print a session's persisted metadata and chronological lifecycle / status events.
    ///
    /// Reads the daemon state directory directly, so exited, removed, and pre-restart sessions
    /// remain queryable even when the daemon is not running.
    Logs {
        /// Session name, exact ID, or unique ID prefix (newest record wins for reused names).
        target: String,

        /// Output the full persisted session record as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Print, install, and verify coding-agent status hooks (claude, codex, gemini, opencode, cursor, agy).
    Hooks {
        #[command(subcommand)]
        action: HooksCommand,
    },

    /// Manage built-in, personal and project Agent Skills and sync them to coding agents.
    Skill {
        #[command(subcommand)]
        action: skill::SkillCommand,
    },

    /// List, preview and start multi-agent workflows (built-in `wells-*` and your own).
    Workflow {
        #[command(subcommand)]
        action: workflow::WorkflowCommand,
    },

    /// Launch the interactive Terminal UI dashboard (Attention Inbox + live preview).
    #[command(visible_alias = "tui")]
    Ui,

    /// Inspect and drive the running Wells desktop app: windows, state, actions, screenshots, diagnostics.
    Desktop {
        #[command(subcommand)]
        action: desktop::DesktopCommand,
    },

    /// Inspect, approve and revoke sandboxed extensions and read their logs.
    Ext {
        #[command(subcommand)]
        action: extensions::ExtCommand,
    },

    /// Manage session metadata (such as binding a vendor-native session hash).
    Session {
        #[command(subcommand)]
        action: SessionCommand,
    },

    /// Inspect built-in and user-configured coding-agent adapters.
    Agents {
        #[command(subcommand)]
        action: AgentsCommand,
    },

    /// Manage remote machines aggregated over SSH Unix socket forwarding.
    Machine {
        #[command(subcommand)]
        action: machine::MachineCommand,
    },

    /// Framed stdio transport endpoints used by trusted remote connection commands.
    Transport {
        #[command(subcommand)]
        action: transport::TransportCommand,
    },

    /// Execute a non-interactive (no-PTY) command locally or over a trusted stdio transport, preserving stdin, stdout, stderr, and exit code.
    Exec {
        /// Execute on a registered remote machine (or `local`) via its trusted transport command or SSH `-T`.
        #[arg(long, value_name = "ALIAS", conflicts_with = "transport_cmd")]
        machine: Option<String>,

        /// Trusted stdio transport command (repeatable argv tokens, or a single quoted command string).
        #[arg(
            long = "transport-cmd",
            value_name = "ARG",
            allow_hyphen_values = true,
            conflicts_with = "machine"
        )]
        transport_cmd: Vec<String>,

        /// Working directory for the executed command.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Extra environment variables in KEY=VALUE format (repeatable).
        #[arg(long = "env", short = 'e', value_name = "K=V")]
        env: Vec<String>,

        /// Abort the command after MS milliseconds (exits with code 124).
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,

        /// Output a structured JSON execution report instead of streaming raw stdout/stderr.
        #[arg(long)]
        json: bool,

        /// Command and arguments to execute (precede with `--` when passing flags).
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// Cross-machine file workflows: read, send, atomic write, exact replace, and remote attachment staging.
    File {
        #[command(subcommand)]
        action: files::FileCommand,
    },

    /// Import Spaces, templates, settings and shortcuts from Herdr (plan by default), or roll back.
    Migrate {
        #[command(subcommand)]
        action: migrate::MigrateCommand,
    },

    /// Check, install or roll back Wells updates (policy: manual, notify, automatic).
    Update {
        #[command(subcommand)]
        action: update::UpdateCommand,
    },

    /// Orchestrate cross-agent teams (create, spawn, status, msg, broadcast, handoff, promote, revive, up).
    Team {
        #[command(subcommand)]
        action: team::TeamCommand,
    },

    /// Jira site login (token in the macOS Keychain), status and logout for issue workflows.
    Jira {
        #[command(subcommand)]
        action: jira::JiraCommand,
    },

    #[command(hide = true)]
    Quota {
        #[command(subcommand)]
        action: quota::QuotaCommand,
    },

    /// List, preview, and launch personal or project single-task agent templates.
    Template {
        #[command(subcommand)]
        action: templates::TemplateCommand,
    },

    /// Query persisted session history directly from state storage (works offline without daemon).
    /// Subcommands import Claude Code and Codex history (opt-in, read-only) and merge it in.
    #[command(args_conflicts_with_subcommands = true)]
    History {
        #[command(subcommand)]
        action: Option<provider_history::HistoryCommand>,

        /// Filter by coding-agent kind (agy, claude, codex, grok, gemini, cursor, opencode, shell).
        #[arg(long, value_name = "KIND")]
        agent: Option<AgentKind>,

        /// Filter by team ID or team name.
        #[arg(long, value_name = "TEAM")]
        team: Option<String>,

        /// Filter by working directory substring (case-insensitive).
        #[arg(long, value_name = "SUBSTR")]
        cwd: Option<String>,

        /// Maximum number of newest sessions to display.
        #[arg(long, short = 'n', value_name = "N")]
        limit: Option<usize>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Revive a historical session using its persisted native agent session hash.
    Resume {
        /// Historical session name, exact ID, or unique ID prefix (newest match wins).
        target: String,

        /// Assign a new unique name to the resumed session.
        #[arg(long, value_name = "NAME")]
        new_name: Option<String>,

        /// Override the working directory for the resumed session.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Show the CLI, daemon, agent CLIs and sessions an outside agent can use (read-only, never starts the daemon).
    Discover(discover::DiscoverArgs),

    /// Let an agent outside Wells own tasks, exchange messages and read events.
    Collab {
        #[command(subcommand)]
        action: collab::CollabCommand,
    },

    /// Submit the structured result of a collaborator's task from inside its session.
    Result {
        #[command(subcommand)]
        action: collab::ResultCommand,
    },

    /// Offer a small set of Wells tools to MCP clients over stdio.
    Mcp {
        #[command(subcommand)]
        action: mcp::McpCommand,
    },
}

#[derive(Debug, Subcommand)]
enum SessionCommand {
    /// Bind a vendor-native session/conversation hash to an existing session for resume synthesis.
    BindHash {
        /// Session name, exact ID, or unique ID prefix (optionally prefixed with `<machine>:`).
        target: String,

        /// Vendor-native session/conversation hash to persist.
        hash: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum AgentsCommand {
    /// List all built-in and custom configured coding-agent adapters.
    Ls {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum HooksCommand {
    /// Print ready-to-use hook configuration JSON or wrapper script for a supported coding agent.
    Print {
        /// Coding agent preset (claude, codex, gemini, opencode, cursor, agy).
        #[arg(value_enum)]
        agent: hooks::AgentPreset,

        /// Override the `wells` binary path embedded in generated hook commands.
        #[arg(long, value_name = "PATH")]
        wells_bin: Option<String>,
    },

    /// Safely install `wells` hooks into a coding agent's settings file or wrapper path (atomic write + backup).
    Install {
        /// Coding agent preset (claude, codex, gemini, opencode, cursor, agy).
        #[arg(value_enum)]
        agent: hooks::AgentPreset,

        /// Override the target settings or wrapper script path.
        #[arg(long, value_name = "PATH")]
        settings_path: Option<PathBuf>,

        /// Override the `wells` binary path embedded in generated hook commands.
        #[arg(long, value_name = "PATH")]
        wells_bin: Option<String>,

        /// Preview changes without modifying any files on disk.
        #[arg(long)]
        dry_run: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Ingest an optional hook JSON payload from stdin (extracting session_id/message) and report status.
    Ingest {
        /// Session name, exact ID, or unique ID prefix (defaults to $WELLS_SESSION_ID).
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,

        /// Semantic agent state (idle, working, blocked/needs_you, done, error).
        #[arg(long, value_name = "STATE")]
        state: AgentState,

        /// Optional reporting app identifier (e.g., claude, codex, gemini, agy).
        #[arg(long, value_name = "APP")]
        app: Option<String>,

        /// Fallback human-readable status message when stdin JSON omits one.
        #[arg(long, value_name = "MSG")]
        message: Option<String>,

        /// Optional explicit vendor-native session hash (overrides stdin JSON).
        #[arg(long, value_name = "HASH")]
        session_hash: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Observe a Claude Code activity hook from stdin for the current Wells session.
    Activity {
        #[arg(long, value_enum)]
        event: hooks::ClaudeActivityEvent,
    },

    /// Run an end-to-end self-check for PTY OSC 7501 and detached no-TTY `wells report` hooks.
    Test {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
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

    /// Install and load the macOS LaunchAgent (`dev.wells.daemon`) so the daemon starts at login.
    InstallLaunchd {
        /// Override the plist path (defaults to ~/Library/LaunchAgents/dev.wells.daemon.plist).
        #[arg(long, value_name = "PATH")]
        plist_path: Option<PathBuf>,

        /// Print the plist and intended launchctl commands without writing or loading anything.
        #[arg(long)]
        dry_run: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Unload the macOS LaunchAgent (`dev.wells.daemon`) and remove its plist.
    UninstallLaunchd {
        /// Override the plist path (defaults to ~/Library/LaunchAgents/dev.wells.daemon.plist).
        #[arg(long, value_name = "PATH")]
        plist_path: Option<PathBuf>,

        /// Print the intended launchctl command without unloading or deleting anything.
        #[arg(long)]
        dry_run: bool,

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

        /// Started by the `launchd` LaunchAgent: exit 0 if another daemon already owns the socket.
        #[arg(long, hide = true)]
        launchd: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if cli.protocol_version {
        println!("{PROTOCOL_VERSION}");
        return ExitCode::SUCCESS;
    }

    let autostart = cli.autostart_enabled();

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
        Some(Commands::Run {
            bg,
            name,
            cwd,
            env,
            cols,
            rows,
            agent,
            team,
            team_id,
            role,
            parent,
            no_parent,
            task,
            session_hash,
            labels,
            preserve,
            resume_cmd,
            json,
            command,
        }) => {
            let env_parent = std::env::var("WELLS_SESSION_ID").ok();
            let parent_session_id = resolve_parent_session_id(parent, no_parent, env_parent);
            let resolved_team_id = team_id.or_else(|| team.clone());
            run_client_command(cli.socket, autostart, move |paths| async move {
                handle_run(
                    paths,
                    bg,
                    RunOptions {
                        name,
                        cwd,
                        env_args: env,
                        cols,
                        rows,
                        agent_kind: agent,
                        team_id: resolved_team_id,
                        team_name: team,
                        role,
                        parent_session_id,
                        agent_session_hash: session_hash,
                        task_summary: task,
                        label_args: labels,
                        preserve: preserve || resume_cmd.is_some(),
                        resume_cmd,
                        as_json: json,
                        command,
                    },
                )
                .await
            })
        }
        Some(Commands::Ls {
            running,
            labels,
            json,
        }) => run_client_command(cli.socket, autostart, move |paths| async move {
            machine::handle_federated_ls(paths, running, labels, json).await
        }),
        Some(Commands::Get { target, json }) => machine::run_routed_client_command(
            cli.socket,
            autostart,
            target,
            move |resolved| async move {
                session_view::handle_get(resolved.paths, resolved.session, json).await
            },
        ),
        Some(Commands::Label {
            target,
            set,
            rm,
            json,
            extra,
        }) => {
            let (set_map, rm_keys) = match parse_label_command_args(&set, &rm, &extra) {
                Ok(parsed) => parsed,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            machine::run_routed_client_command(
                cli.socket,
                autostart,
                target,
                move |resolved| async move {
                    handle_label(resolved.paths, resolved.session, set_map, rm_keys, json).await
                },
            )
        }
        Some(Commands::Read {
            target,
            lines,
            raw,
            json,
        }) => machine::run_routed_client_command(
            cli.socket,
            autostart,
            target,
            move |resolved| async move {
                handle_read(resolved.paths, resolved.session, lines, raw, json).await
            },
        ),
        Some(Commands::Send {
            target,
            text,
            no_enter,
            keys,
            raw,
            re,
            json,
        }) if target.starts_with("collab:") || re.is_some() => collab::send_to_collaborator(
            cli.socket,
            autostart,
            collab::CollaboratorMessage {
                target,
                text,
                re,
                plain: !raw && !no_enter && keys.is_empty(),
                json,
            },
        ),
        Some(Commands::Send {
            target,
            text,
            no_enter,
            keys,
            raw,
            re: _,
            json,
        }) => machine::run_routed_client_command(
            cli.socket,
            autostart,
            target,
            move |resolved| async move {
                let caller = messaging::caller_session_id().filter(|_| !raw && keys.is_empty());
                match (caller, text) {
                    (Some(caller), Some(text)) => {
                        messaging::send_as_agent(
                            resolved.paths,
                            resolved.session,
                            text,
                            no_enter,
                            &caller,
                            json,
                        )
                        .await
                    }
                    (_, text) => {
                        handle_send(resolved.paths, resolved.session, text, no_enter, keys, json)
                            .await
                    }
                }
            },
        ),
        Some(Commands::Deliver {
            target,
            text,
            no_enter,
            timeout_ms,
            quiet_ms,
            idempotency_key,
            allow_while_blocked,
            json,
        }) => machine::run_routed_client_command(
            cli.socket,
            autostart,
            target,
            move |resolved| async move {
                handle_deliver(
                    resolved.paths,
                    SessionDeliverParams {
                        target: resolved.session,
                        text,
                        no_enter,
                        idempotency_key,
                        timeout_ms,
                        quiet_ms,
                        allow_while_blocked,
                        envelope: None,
                    },
                    json,
                )
                .await
            },
        ),
        Some(Commands::DeliverCancel {
            target,
            delivery_id,
            json,
        }) => machine::run_routed_client_command(
            cli.socket,
            autostart,
            target,
            move |resolved| async move {
                handle_deliver_cancel(
                    resolved.paths,
                    SessionDeliverCancelParams {
                        target: resolved.session,
                        delivery_id,
                    },
                    json,
                )
                .await
            },
        ),
        Some(Commands::Report {
            target,
            state,
            app,
            message,
            session_hash,
            task,
            choices,
            json,
        }) => {
            let env_session_id = std::env::var("WELLS_SESSION_ID").ok();
            let resolved_target = match resolve_report_target(target, env_session_id) {
                Ok(t) => t,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            run_client_command(cli.socket, autostart, move |paths| async move {
                handle_report(
                    paths,
                    resolved_target,
                    state,
                    app,
                    message,
                    session_hash,
                    task,
                    choices,
                    json,
                )
                .await
            })
        }
        Some(Commands::Attention { team, json }) => {
            run_client_command(cli.socket, autostart, move |paths| async move {
                attention::handle_attention(paths, team, json).await
            })
        }
        Some(Commands::Reply {
            target,
            text,
            no_enter,
            json,
        }) => machine::run_routed_client_command(
            cli.socket,
            autostart,
            target,
            move |resolved| async move {
                attention::handle_reply(resolved.paths, resolved.session, text, no_enter, json)
                    .await
            },
        ),
        Some(Commands::Events { target, json }) => {
            run_client_command(cli.socket, autostart, move |paths| async move {
                handle_events(paths, target, json).await
            })
        }
        Some(Commands::Wait {
            target,
            states,
            timeout,
            json,
        }) => {
            let timeout_ms = match parse_timeout_secs(timeout) {
                Ok(ms) => ms,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let normalized_states = normalize_wait_states(states);
            machine::run_routed_client_command(
                cli.socket,
                autostart,
                target,
                move |resolved| async move {
                    handle_wait(
                        resolved.paths,
                        resolved.session,
                        normalized_states,
                        timeout_ms,
                        json,
                    )
                    .await
                },
            )
        }
        Some(Commands::Supervise {
            targets,
            parent,
            any,
            states,
            match_text,
            match_regex,
            raw,
            timeout_ms,
            report_interval_ms,
            interrupt_on_timeout,
            interrupt_grace_ms,
            force_interrupt,
            no_interrupt_on_cancel,
            notify_parent,
            no_notify_parent,
            supervision_id,
            json,
        }) => {
            let output_match =
                match supervision::build_output_condition(match_text, match_regex, raw) {
                    Ok(cond) => cond,
                    Err(err) => {
                        eprintln!("error: {err}");
                        return ExitCode::FAILURE;
                    }
                };
            let notify_toggle = if notify_parent {
                Some(true)
            } else if no_notify_parent {
                Some(false)
            } else {
                None
            };
            let env_session_id = std::env::var("WELLS_SESSION_ID").ok();
            let resolved_parent = supervision::resolve_supervise_parent(
                &targets,
                parent,
                notify_toggle,
                env_session_id,
            );
            run_client_command(cli.socket, autostart, move |paths| async move {
                supervision::handle_supervise(
                    paths,
                    supervision::SuperviseCliOptions {
                        targets,
                        parent: resolved_parent,
                        any,
                        states,
                        output_match,
                        timeout_ms,
                        report_interval_ms,
                        interrupt_on_timeout,
                        interrupt_grace_ms,
                        force_interrupt,
                        interrupt_on_cancel: !no_interrupt_on_cancel,
                        notify_parent: notify_toggle,
                        supervision_id,
                        as_json: json,
                    },
                )
                .await
            })
        }
        Some(Commands::SuperviseCancel {
            supervision_id,
            interrupt,
            grace_ms,
            force,
            json,
        }) => run_client_command(cli.socket, autostart, move |paths| async move {
            supervision::handle_supervise_cancel(
                paths,
                SessionSuperviseCancelParams {
                    supervision_id,
                    interrupt_children: interrupt,
                    grace_ms,
                    force,
                },
                json,
            )
            .await
        }),
        Some(Commands::ParentNotify {
            target,
            on,
            off,
            quiet_ms,
            json,
        }) => {
            let env_session_id = std::env::var("WELLS_SESSION_ID").ok();
            let resolved_target =
                match supervision::resolve_parent_notify_target(target, env_session_id) {
                    Ok(t) => t,
                    Err(err) => {
                        eprintln!("error: {err}");
                        return ExitCode::FAILURE;
                    }
                };
            let enabled = if on {
                Some(true)
            } else if off {
                Some(false)
            } else {
                None
            };
            machine::run_routed_client_command(
                cli.socket,
                autostart,
                resolved_target,
                move |resolved| async move {
                    supervision::handle_parent_notify(
                        resolved.paths,
                        SessionParentNotifyParams {
                            target: resolved.session,
                            enabled,
                            quiet_ms,
                        },
                        json,
                    )
                    .await
                },
            )
        }
        Some(Commands::Preserve {
            target,
            on,
            off,
            resume_cmd,
            clear_resume_cmd,
            json,
        }) => {
            let preserved = recovery::resolve_preserve_flag(on, off, resume_cmd.is_some());
            machine::run_routed_client_command(
                cli.socket,
                autostart,
                target,
                move |resolved| async move {
                    recovery::handle_preserve(
                        resolved.paths,
                        SessionPreserveParams {
                            target: resolved.session,
                            preserved,
                            resume_cmd,
                            clear_resume_cmd,
                        },
                        json,
                    )
                    .await
                },
            )
        }
        Some(Commands::Recover {
            dry_run,
            target,
            include_exited,
            json,
        }) => run_client_command(cli.socket, autostart, move |paths| async move {
            recovery::handle_recover(
                paths,
                SessionRecoverParams {
                    target,
                    dry_run,
                    include_exited,
                },
                json,
            )
            .await
        }),
        Some(Commands::Attach { target, detach_key }) => {
            let detach_byte = match attach::parse_detach_key(&detach_key) {
                Ok(byte) => byte,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            machine::run_routed_client_command(
                cli.socket,
                autostart,
                target,
                move |resolved| async move {
                    attach::handle_attach(resolved.paths, resolved.session, detach_byte).await
                },
            )
        }
        Some(Commands::Kill {
            target,
            all,
            grace_ms,
            force,
            json,
        }) => match target {
            Some(target) if !all => machine::run_routed_client_command(
                cli.socket,
                autostart,
                target,
                move |resolved| async move {
                    handle_kill(resolved.paths, resolved.session, grace_ms, force, json).await
                },
            ),
            _ => run_client_command(cli.socket, false, move |paths| async move {
                handle_kill_all(paths, grace_ms, force, json).await
            }),
        },
        Some(Commands::Rm {
            target,
            force,
            json,
        }) => machine::run_routed_client_command(
            cli.socket,
            autostart,
            target,
            move |resolved| async move {
                handle_rm(resolved.paths, resolved.session, force, json).await
            },
        ),
        Some(Commands::Logs { target, json }) => logs::handle_logs(cli.socket, target, json),
        Some(Commands::Hooks { action }) => match action {
            HooksCommand::Print { agent, wells_bin } => hooks::handle_hooks_print(agent, wells_bin),
            HooksCommand::Install {
                agent,
                settings_path,
                wells_bin,
                dry_run,
                json,
            } => hooks::handle_hooks_install(agent, settings_path, wells_bin, dry_run, json),
            HooksCommand::Ingest {
                target,
                state,
                app,
                message,
                session_hash,
                json,
            } => {
                let env_session_id = std::env::var("WELLS_SESSION_ID").ok();
                let resolved_target = match resolve_report_target(target, env_session_id) {
                    Ok(t) => t,
                    Err(err) => {
                        eprintln!("error: {err}");
                        return ExitCode::FAILURE;
                    }
                };
                run_client_command(cli.socket, autostart, move |paths| async move {
                    hooks::handle_hooks_ingest(
                        paths,
                        resolved_target,
                        state,
                        app,
                        message,
                        session_hash,
                        json,
                    )
                    .await
                })
            }
            HooksCommand::Activity { event } => hooks::handle_hooks_activity(cli.socket, event),
            HooksCommand::Test { json } => {
                run_client_command(cli.socket, autostart, move |paths| async move {
                    hooks::handle_hooks_test(paths, json).await
                })
            }
        },
        Some(Commands::Skill { action }) => skill::run_skill_command(action),
        Some(Commands::Workflow { action }) => {
            workflow::run_workflow_command(cli.socket, autostart, action)
        }
        Some(Commands::Ui) => run_client_command(cli.socket, autostart, move |paths| async move {
            let detach_byte = attach::parse_detach_key(attach::DEFAULT_DETACH_KEY)
                .expect("default detach key must be valid");
            match wells_tui::run_dashboard(
                &paths,
                autostart,
                move |attach_paths, target| async move {
                    let _ = attach::handle_attach(attach_paths, target, detach_byte).await;
                },
            )
            .await
            {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            }
        }),
        Some(Commands::Session { action }) => match action {
            SessionCommand::BindHash { target, hash, json } => machine::run_routed_client_command(
                cli.socket,
                autostart,
                target,
                move |resolved| async move {
                    handle_bind_hash(resolved.paths, resolved.session, hash, json).await
                },
            ),
        },
        Some(Commands::Agents { action }) => match action {
            AgentsCommand::Ls { json } => handle_agents_ls(json),
        },
        Some(Commands::Machine { action }) => machine::run_machine_command(cli.socket, action),
        Some(Commands::Desktop { action }) => desktop::run_desktop_command(cli.socket, action),
        Some(Commands::Ext { action }) => extensions::run_ext_command(action),
        Some(Commands::Transport { action }) => transport::run_transport_command(action),
        Some(Commands::Exec {
            machine,
            transport_cmd,
            cwd,
            env,
            timeout_ms,
            json,
            command,
        }) => transport::run_exec_command(
            cli.socket,
            transport::ExecCommandArgs {
                machine,
                transport_cmd,
                cwd,
                env,
                timeout_ms,
                json,
                command,
            },
        ),
        Some(Commands::File { action }) => files::run_file_command(cli.socket, autostart, action),
        Some(Commands::Update { action }) => update::run_update_command(cli.socket, action),
        Some(Commands::Migrate { action }) => migrate::run_migrate_command(cli.socket, action),
        Some(Commands::Team { action }) => team::run_team_command(cli.socket, autostart, action),
        Some(Commands::Jira { action }) => jira::run_jira_command(action),
        Some(Commands::Quota { action }) => quota::run_quota_command(action),
        Some(Commands::Template { action }) => {
            templates::run_template_command(cli.socket, autostart, action)
        }
        Some(Commands::History {
            action: Some(action),
            ..
        }) => provider_history::run_history_command(cli.socket, action),
        Some(Commands::History {
            action: None,
            agent,
            team,
            cwd,
            limit,
            json,
        }) => team::handle_history(cli.socket, agent, team, cwd, limit, json),
        Some(Commands::Resume {
            target,
            new_name,
            cwd,
            json,
        }) => run_client_command(cli.socket, autostart, move |paths| async move {
            team::handle_resume(paths, target, new_name, cwd, json).await
        }),
        Some(Commands::Discover(args)) => discover::run(cli.socket, args),
        Some(Commands::Collab { action }) => collab::run(cli.socket, autostart, action),
        Some(Commands::Result { action }) => collab::run_result(cli.socket, autostart, action),
        Some(Commands::Mcp { action }) => mcp::run(cli.socket, action),
        None => {
            println!(
                "wells {} (protocol {}) — run `wells --help` or `wells schema`.",
                wells_core::BINARY_VERSION,
                PROTOCOL_VERSION
            );
            ExitCode::SUCCESS
        }
    }
}

fn run_client_command<F, Fut>(
    socket_override: Option<PathBuf>,
    autostart: bool,
    handler: F,
) -> ExitCode
where
    F: FnOnce(RuntimePaths) -> Fut,
    Fut: std::future::Future<Output = ExitCode>,
{
    let paths = match RuntimePaths::resolve(socket_override.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    runtime.block_on(async move {
        let exe_path = match std::env::current_exe() {
            Ok(path) => path,
            Err(err) => {
                eprintln!("error: failed to locate current `wells` executable: {err}");
                return ExitCode::FAILURE;
            }
        };

        match ensure_running(&exe_path, &paths, socket_override.as_deref(), autostart).await {
            Ok(status) => warn_on_version_mismatch(&status),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }

        handler(paths).await
    })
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
                launchd,
            } => handle_server_run(paths, daemonized && !foreground, launchd).await,
            ServerCommand::InstallLaunchd {
                plist_path,
                dry_run,
                json,
            } => launchd::handle_install_launchd(&paths, plist_path, dry_run, json),
            ServerCommand::UninstallLaunchd {
                plist_path,
                dry_run,
                json,
            } => launchd::handle_uninstall_launchd(plist_path, dry_run, json),
        }
    })
}

struct RunOptions {
    name: Option<String>,
    cwd: Option<PathBuf>,
    env_args: Vec<String>,
    cols: Option<u16>,
    rows: Option<u16>,
    agent_kind: Option<AgentKind>,
    team_id: Option<String>,
    team_name: Option<String>,
    role: Option<TeamRole>,
    parent_session_id: Option<SessionId>,
    agent_session_hash: Option<String>,
    task_summary: Option<String>,
    label_args: Vec<String>,
    preserve: bool,
    resume_cmd: Option<String>,
    as_json: bool,
    command: Vec<String>,
}

async fn handle_run(paths: RuntimePaths, bg: bool, opts: RunOptions) -> ExitCode {
    let RunOptions {
        name,
        cwd,
        env_args,
        cols,
        rows,
        agent_kind,
        team_id,
        team_name,
        role,
        parent_session_id,
        agent_session_hash,
        task_summary,
        label_args,
        preserve,
        resume_cmd,
        as_json,
        command,
    } = opts;
    if let Some(ref raw_resume) = resume_cmd
        && let Err(err) = parse_command_tokens(raw_resume)
    {
        eprintln!("error: invalid --resume-cmd: {err}");
        return ExitCode::FAILURE;
    }
    let mut env = BTreeMap::new();
    for raw in &env_args {
        match parse_env_arg(raw) {
            Ok((k, v)) => {
                env.insert(k, v);
            }
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut labels = BTreeMap::new();
    for raw in &label_args {
        match parse_label_kv(raw) {
            Ok((k, v)) => {
                labels.insert(k, v);
            }
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let resolved_cwd = match cwd {
        Some(dir) if dir.is_absolute() => Some(dir.to_string_lossy().into_owned()),
        Some(dir) => match std::env::current_dir() {
            Ok(base) => Some(base.join(dir).to_string_lossy().into_owned()),
            Err(_) => Some(dir.to_string_lossy().into_owned()),
        },
        None => std::env::current_dir()
            .ok()
            .map(|p| p.to_string_lossy().into_owned()),
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let params = SessionSpawnParams {
        name,
        command,
        cwd: resolved_cwd,
        env,
        cols,
        rows,
        agent_kind,
        team_id,
        team_name,
        role,
        parent_session_id,
        agent_session_hash,
        task_summary,
        worktree_path: None,
        labels,
    };

    let spawned = match client.session_spawn(&params).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if preserve {
        match client
            .session_preserve(&SessionPreserveParams {
                target: spawned.session.id.as_str().to_owned(),
                preserved: Some(true),
                resume_cmd,
                clear_resume_cmd: false,
            })
            .await
        {
            Ok(pres) => {
                for warn in &pres.warnings {
                    eprintln!("warning: {warn}");
                }
            }
            Err(err) => {
                eprintln!(
                    "error: failed to preserve session {}: {err}",
                    spawned.session.id
                );
                return ExitCode::FAILURE;
            }
        }
    }

    if bg {
        if as_json {
            println!(
                "{}",
                serde_json::to_string_pretty(&spawned).expect("spawn result JSON serialization")
            );
        } else {
            match &spawned.session.name {
                Some(session_name) => println!("{} ({})", spawned.session.id, session_name),
                None => println!("{}", spawned.session.id),
            }
        }
        return ExitCode::SUCCESS;
    }

    // Foreground mode: stream output until the child exits and propagate its exact exit code.
    let session_id = spawned.session.id.as_str().to_owned();
    let mut emitted_bytes = 0usize;

    loop {
        if !as_json {
            match client
                .session_read(&SessionReadParams {
                    target: session_id.clone(),
                    lines: None,
                    raw: true,
                })
                .await
            {
                Ok(read) => {
                    if let Err(err) = emit_new_output(&read.content, &mut emitted_bytes) {
                        eprintln!("error: failed writing session output: {err}");
                        return ExitCode::FAILURE;
                    }
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            }
        }

        let current = match client.session_get(&session_id).await {
            Ok(res) => res,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        };

        if current.session.process.is_exited() {
            if !as_json {
                if let Ok(final_read) = client
                    .session_read(&SessionReadParams {
                        target: session_id.clone(),
                        lines: None,
                        raw: true,
                    })
                    .await
                {
                    let _ = emit_new_output(&final_read.content, &mut emitted_bytes);
                }
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&current).expect("session JSON serialization")
                );
            }
            return exit_code_from_process(&current.session.process);
        }

        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn handle_read(
    paths: RuntimePaths,
    target: String,
    lines: Option<usize>,
    raw: bool,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .session_read(&SessionReadParams { target, lines, raw })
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
            serde_json::to_string_pretty(&result).expect("read result JSON serialization")
        );
    } else if raw {
        let mut stdout = std::io::stdout().lock();
        if let Err(err) = stdout
            .write_all(result.content.as_bytes())
            .and_then(|()| stdout.flush())
        {
            eprintln!("error: failed writing raw session output: {err}");
            return ExitCode::FAILURE;
        }
    } else if !result.content.is_empty() {
        println!("{}", result.content);
    }
    ExitCode::SUCCESS
}

async fn handle_send(
    paths: RuntimePaths,
    target: String,
    text: Option<String>,
    no_enter: bool,
    keys: Vec<String>,
    as_json: bool,
) -> ExitCode {
    if text.is_none() && keys.is_empty() {
        eprintln!("error: `wells send` requires TEXT or at least one --keys value");
        return ExitCode::FAILURE;
    }

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .session_send(&SessionSendParams {
            target,
            text,
            no_enter,
            keys,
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
            serde_json::to_string_pretty(&result).expect("send result JSON serialization")
        );
    } else {
        println!(
            "sent {} bytes to session {}",
            result.bytes_written, result.session_id
        );
    }
    ExitCode::SUCCESS
}

fn delivery_exit_code(status: DeliveryStatus) -> ExitCode {
    match status {
        DeliveryStatus::Sent | DeliveryStatus::Queued | DeliveryStatus::DuplicateIgnored => {
            ExitCode::SUCCESS
        }
        DeliveryStatus::TimedOut => ExitCode::from(EXIT_CODE_TIMEOUT),
        DeliveryStatus::Cancelled | DeliveryStatus::BlockedRefused => ExitCode::FAILURE,
    }
}

async fn handle_deliver(
    paths: RuntimePaths,
    params: SessionDeliverParams,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client.session_deliver(&params).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("deliver result JSON serialization")
        );
    } else {
        match result.status {
            DeliveryStatus::Sent => println!(
                "delivered {} ({} bytes) to session {} (waited {}ms)",
                result.delivery_id, result.bytes_written, result.session_id, result.waited_ms
            ),
            DeliveryStatus::Queued => println!(
                "queued {} for session {} (queue depth: {})",
                result.delivery_id, result.session_id, result.queued_depth
            ),
            DeliveryStatus::DuplicateIgnored => println!(
                "ignored duplicate delivery {} for session {}",
                result.delivery_id, result.session_id
            ),
            DeliveryStatus::TimedOut => eprintln!(
                "timed out delivering {} to session {}: {}",
                result.delivery_id,
                result.session_id,
                result
                    .reason
                    .as_deref()
                    .unwrap_or("active user draft did not finish in time")
            ),
            DeliveryStatus::Cancelled => eprintln!(
                "cancelled delivery {} for session {}: {}",
                result.delivery_id,
                result.session_id,
                result.reason.as_deref().unwrap_or("cancelled")
            ),
            DeliveryStatus::BlockedRefused => eprintln!(
                "refused delivery {} for session {}: {}",
                result.delivery_id,
                result.session_id,
                result
                    .reason
                    .as_deref()
                    .unwrap_or("session is blocked (Needs You)")
            ),
        }
    }

    delivery_exit_code(result.status)
}

async fn handle_deliver_cancel(
    paths: RuntimePaths,
    params: SessionDeliverCancelParams,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client.session_deliver_cancel(&params).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result)
                .expect("deliver_cancel result JSON serialization")
        );
    } else {
        println!(
            "cancelled {} queued delivery(s) for session {}",
            result.cancelled, result.session_id
        );
    }
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
async fn handle_report(
    paths: RuntimePaths,
    target: String,
    state: AgentState,
    app: Option<String>,
    message: Option<String>,
    session_hash: Option<String>,
    task_summary: Option<String>,
    choices: Vec<String>,
    as_json: bool,
) -> ExitCode {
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
            choices,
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
            serde_json::to_string_pretty(&result).expect("report result JSON serialization")
        );
    } else {
        println!(
            "reported {} for session {}",
            result.status.state, result.session_id
        );
    }
    ExitCode::SUCCESS
}

async fn handle_bind_hash(
    paths: RuntimePaths,
    target: String,
    hash: String,
    as_json: bool,
) -> ExitCode {
    let trimmed = hash.trim();
    if trimmed.is_empty() {
        eprintln!("error: session hash must not be empty");
        return ExitCode::FAILURE;
    }

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .session_update_meta(&SessionUpdateMetaParams {
            target,
            agent_session_hash: Some(trimmed.to_owned()),
            ..Default::default()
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
            serde_json::to_string_pretty(&result).expect("update_meta JSON serialization")
        );
    } else {
        let label =
            format_session_label(result.session.id.as_str(), result.session.name.as_deref());
        println!("bound session hash {trimmed} to {label}");
    }
    ExitCode::SUCCESS
}

fn parse_label_command_args(
    set_flags: &[String],
    rm_flags: &[String],
    extra: &[String],
) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
    let mut set_map = BTreeMap::new();
    let mut rm_keys: Vec<String> = Vec::new();

    for raw in set_flags {
        let (k, v) = parse_label_kv(raw)?;
        set_map.insert(k, v);
    }
    for raw in rm_flags {
        validate_label_key(raw)?;
        if !rm_keys.iter().any(|existing| existing == raw) {
            rm_keys.push(raw.clone());
        }
    }

    if !extra.is_empty() {
        match extra[0].as_str() {
            "set" => {
                if extra.len() < 2 {
                    return Err(
                        "`wells label <target> set` requires at least one KEY=VALUE".to_owned()
                    );
                }
                for raw in &extra[1..] {
                    let (k, v) = parse_label_kv(raw)?;
                    set_map.insert(k, v);
                }
            }
            "rm" => {
                if extra.len() < 2 {
                    return Err("`wells label <target> rm` requires at least one KEY".to_owned());
                }
                for raw in &extra[1..] {
                    validate_label_key(raw)?;
                    if !rm_keys.iter().any(|existing| existing == raw) {
                        rm_keys.push(raw.clone());
                    }
                }
            }
            other => {
                return Err(format!(
                    "unexpected argument {other:?}; use `--set K=V`, `--rm KEY`, or positional `set K=V...` / `rm KEY...`"
                ));
            }
        }
    }

    if set_map.is_empty() && rm_keys.is_empty() {
        return Err(
            "`wells label` requires at least one `--set K=V` or `--rm KEY` (or positional `set K=V...` / `rm KEY...`)"
                .to_owned(),
        );
    }

    for key in &rm_keys {
        if set_map.contains_key(key) {
            return Err(format!(
                "label key {key:?} cannot be both set and removed in the same command"
            ));
        }
    }

    Ok((set_map, rm_keys))
}

async fn handle_label(
    paths: RuntimePaths,
    target: String,
    set: BTreeMap<String, String>,
    remove: Vec<String>,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .session_label(&SessionLabelParams {
            target,
            set,
            remove,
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
            serde_json::to_string_pretty(&result).expect("label result JSON serialization")
        );
    } else {
        let target_label = match &result.address {
            Some(addr) => format!("{} ({addr})", result.session_id),
            None => result.session_id.to_string(),
        };
        if result.labels.is_empty() {
            println!("updated labels for session {target_label}: (none)");
        } else {
            let formatted = result
                .labels
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(", ");
            println!("updated labels for session {target_label}: {formatted}");
        }
    }
    ExitCode::SUCCESS
}

fn handle_agents_ls(as_json: bool) -> ExitCode {
    let registry = AgentRegistry::load_default();
    let adapters = registry.list();
    if as_json {
        let payload = json!({ "adapters": adapters });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("adapters JSON serialization")
        );
    } else {
        print!("{}", format_adapters_table(adapters));
    }
    ExitCode::SUCCESS
}

fn format_adapters_table(adapters: &[AgentAdapter]) -> String {
    let headers = [
        "KIND",
        "ICON",
        "NAME",
        "BINARY",
        "ACCENT",
        "RESUME TEMPLATE",
    ];
    let mut rows: Vec<[String; 6]> = Vec::with_capacity(adapters.len());
    let mut widths = headers.map(|h| h.chars().count());

    for a in adapters {
        let row = [
            a.kind.to_string(),
            a.icon_glyph.clone(),
            a.display_name.clone(),
            a.cli_binary.clone(),
            a.accent_hex.clone(),
            a.resume_template_display(),
        ];
        for (i, cell) in row.iter().enumerate() {
            let w = cell.chars().count();
            if w > widths[i] {
                widths[i] = w;
            }
        }
        rows.push(row);
    }

    let pad = |text: &str, width: usize| -> String {
        let len = text.chars().count();
        if len >= width {
            text.to_owned()
        } else {
            let mut s = String::with_capacity(text.len() + (width - len));
            s.push_str(text);
            for _ in 0..(width - len) {
                s.push(' ');
            }
            s
        }
    };

    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}  {}  {}  {}  {}\n",
        pad(headers[0], widths[0]),
        pad(headers[1], widths[1]),
        pad(headers[2], widths[2]),
        pad(headers[3], widths[3]),
        pad(headers[4], widths[4]),
        headers[5],
    ));
    for row in &rows {
        out.push_str(&format!(
            "{}  {}  {}  {}  {}  {}\n",
            pad(&row[0], widths[0]),
            pad(&row[1], widths[1]),
            pad(&row[2], widths[2]),
            pad(&row[3], widths[3]),
            pad(&row[4], widths[4]),
            row[5],
        ));
    }
    out
}

fn resolve_parent_session_id(
    explicit_parent: Option<String>,
    no_parent: bool,
    env_session_id: Option<String>,
) -> Option<SessionId> {
    if no_parent {
        return None;
    }
    if let Some(raw) = explicit_parent {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(SessionId::new(trimmed));
        }
    }
    if let Some(raw) = env_session_id {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(SessionId::new(trimmed));
        }
    }
    None
}

async fn handle_events(paths: RuntimePaths, target: Option<String>, as_json: bool) -> ExitCode {
    let client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut sub = match client
        .events_subscribe(&EventsSubscribeParams { target })
        .await
    {
        Ok(sub) => sub,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut sigint = match signal(SignalKind::interrupt()) {
        Ok(sig) => sig,
        Err(err) => {
            eprintln!("error: failed to install SIGINT handler: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(sig) => sig,
        Err(err) => {
            eprintln!("error: failed to install SIGTERM handler: {err}");
            return ExitCode::FAILURE;
        }
    };

    loop {
        tokio::select! {
            biased;
            _ = sigint.recv() => return ExitCode::SUCCESS,
            _ = sigterm.recv() => return ExitCode::SUCCESS,
            next = sub.next_event() => match next {
                Ok(Some(notif)) => {
                    let line = if as_json {
                        format_event_json(&notif)
                    } else {
                        format_event_human(&notif)
                    };
                    let write_res = {
                        let mut stdout = std::io::stdout().lock();
                        writeln!(stdout, "{line}").and_then(|()| stdout.flush())
                    };
                    if let Err(err) = write_res {
                        if err.kind() == ErrorKind::BrokenPipe {
                            return ExitCode::SUCCESS;
                        }
                        eprintln!("error: failed writing event output: {err}");
                        return ExitCode::FAILURE;
                    }
                }
                Ok(None) => return ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }
}

async fn handle_wait(
    paths: RuntimePaths,
    target: String,
    states: Vec<WaitCondition>,
    timeout_ms: Option<u64>,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    match client
        .session_wait(&SessionWaitParams {
            target,
            states,
            timeout_ms,
        })
        .await
    {
        Ok(result) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&result).expect("wait result JSON serialization")
                );
            } else {
                let label = match &result.session.name {
                    Some(name) => format!("{} ({name})", result.session.id),
                    None => result.session.id.to_string(),
                };
                println!("session {label} matched {}", result.matched);
            }
            ExitCode::SUCCESS
        }
        Err(CoreError::RpcError(ref rpc_err)) if rpc_err.code == error_code::TIMEOUT => {
            if as_json {
                let doc = json!({
                    "timed_out": true,
                    "error": rpc_err,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&doc).expect("timeout JSON serialization")
                );
            } else {
                eprintln!("error: {}", rpc_err.message);
            }
            ExitCode::from(EXIT_CODE_TIMEOUT)
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn handle_kill(
    paths: RuntimePaths,
    target: String,
    grace_ms: Option<u64>,
    force: bool,
    as_json: bool,
) -> ExitCode {
    let timeout_ms = if force {
        5_000
    } else {
        grace_ms
            .unwrap_or(DEFAULT_KILL_GRACE_MS)
            .saturating_add(5_000)
    };
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client.with_timeout(Duration::from_millis(timeout_ms)),
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .session_kill(&SessionKillParams {
            target,
            grace_ms,
            force,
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
            serde_json::to_string_pretty(&result).expect("kill result JSON serialization")
        );
    } else {
        let label = match &result.session.name {
            Some(name) => format!("{} ({name})", result.session.id),
            None => result.session.id.to_string(),
        };
        if result.escalated_sigkill {
            println!("killed session {label} (escalated to SIGKILL)");
        } else {
            println!("killed session {label}");
        }
    }
    ExitCode::SUCCESS
}

fn kill_all_order(sessions: Vec<SessionInfo>, own_id: Option<&str>) -> Vec<SessionInfo> {
    let (own, mut others): (Vec<_>, Vec<_>) = sessions
        .into_iter()
        .filter(|session| !session.process.is_exited())
        .partition(|session| Some(session.id.as_str()) == own_id);
    others.extend(own);
    others
}

async fn handle_kill_all(
    paths: RuntimePaths,
    grace_ms: Option<u64>,
    force: bool,
    as_json: bool,
) -> ExitCode {
    let timeout_ms = if force {
        5_000
    } else {
        grace_ms
            .unwrap_or(DEFAULT_KILL_GRACE_MS)
            .saturating_add(5_000)
    };
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client.with_timeout(Duration::from_millis(timeout_ms)),
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let sessions = match client
        .session_list(&SessionListParams {
            include_exited: false,
        })
        .await
    {
        Ok(res) => res.sessions,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let own_id = std::env::var("WELLS_SESSION_ID").ok();
    let targets = kill_all_order(sessions, own_id.as_deref());

    let mut killed = Vec::new();
    let mut failed = Vec::new();
    for session in targets {
        let id = session.id.to_string();
        match client
            .session_kill(&SessionKillParams {
                target: id.clone(),
                grace_ms,
                force,
            })
            .await
        {
            Ok(res) => {
                if !as_json {
                    let label = match &res.session.name {
                        Some(name) => format!("{id} ({name})"),
                        None => id.clone(),
                    };
                    println!("killed session {label}");
                }
                killed.push(res);
            }
            Err(err) => {
                eprintln!("error: failed to kill session {id}: {err}");
                failed.push(json!({ "session_id": id, "error": err.to_string() }));
            }
        }
    }

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "killed": killed, "failed": failed }))
                .expect("kill --all JSON serialization")
        );
    } else if killed.is_empty() && failed.is_empty() {
        println!("no running sessions");
    } else {
        println!("killed {} session(s)", killed.len());
    }
    if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn handle_rm(paths: RuntimePaths, target: String, force: bool, as_json: bool) -> ExitCode {
    let timeout = if force {
        Duration::from_millis(DEFAULT_KILL_GRACE_MS.saturating_add(5_000))
    } else {
        DEFAULT_RPC_TIMEOUT
    };
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client.with_timeout(timeout),
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .session_remove(&SessionRemoveParams { target, force })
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
            serde_json::to_string_pretty(&result).expect("remove result JSON serialization")
        );
    } else {
        println!("removed session {}", result.session_id);
    }
    ExitCode::SUCCESS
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
        quota::enable_statusline_hook(&server);

        let status = ServerStatusResult {
            protocol_version: PROTOCOL_VERSION.to_owned(),
            server_version: wells_core::BINARY_VERSION.to_owned(),
            binary_version: wells_core::BINARY_VERSION.to_owned(),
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
            warn_on_version_mismatch(&status);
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

async fn handle_server_run(paths: RuntimePaths, ignore_sighup: bool, launchd: bool) -> ExitCode {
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
            return if launchd {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    quota::enable_statusline_hook(&server);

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
            warn_on_version_mismatch(&status);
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

fn warn_on_version_mismatch(status: &ServerStatusResult) {
    if let Some(warning) = format_version_warning(&check_daemon_version(status)) {
        eprintln!("{warning}");
    }
}

fn print_status_table(status: &ServerStatusResult) {
    println!("Status:           running");
    println!("PID:              {}", status.pid);
    println!("Server version:   {}", status.server_version);
    println!("Binary version:   {}", status.binary_version);
    println!("Protocol version: {}", status.protocol_version);
    println!("Uptime:           {}ms", status.uptime_ms);
    println!(
        "Sessions:         {} total ({} running)",
        status.session_count, status.running_session_count
    );
    println!("Socket:           {}", status.socket_path);
}

fn resolve_report_target(
    target: Option<String>,
    env_session_id: Option<String>,
) -> Result<String, String> {
    if let Some(raw) = target {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("`--target` must not be empty".to_owned());
        }
        return Ok(trimmed.to_owned());
    }
    if let Some(env_id) = env_session_id {
        let trimmed = env_id.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_owned());
        }
    }
    Err("missing session target: pass `--target <NAME|ID>` or set WELLS_SESSION_ID".to_owned())
}

fn normalize_wait_states(states: Vec<WaitCondition>) -> Vec<WaitCondition> {
    if states.is_empty() {
        DEFAULT_WAIT_CONDITIONS.to_vec()
    } else {
        states
    }
}

fn parse_timeout_secs(timeout: Option<f64>) -> Result<Option<u64>, String> {
    let Some(secs) = timeout else {
        return Ok(None);
    };
    if !secs.is_finite() || secs < 0.0 {
        return Err(format!(
            "invalid --timeout value {secs}: must be a finite non-negative number of seconds"
        ));
    }
    let millis_f = secs * 1000.0;
    if !millis_f.is_finite() || millis_f > u64::MAX as f64 {
        return Err(format!("invalid --timeout value {secs}: value too large"));
    }
    let rounded = millis_f.round() as u64;
    let clamped = if secs > 0.0 && rounded == 0 {
        1
    } else {
        rounded
    };
    Ok(Some(clamped))
}

fn format_event_json(notif: &EventsNotification) -> String {
    let mut value =
        serde_json::to_value(&notif.event).expect("DaemonEvent JSON serialization must succeed");
    if let Some(lagged) = notif.lagged
        && let Some(obj) = value.as_object_mut()
    {
        obj.insert("lagged".to_owned(), json!(lagged));
    }
    serde_json::to_string(&value).expect("event NDJSON serialization must succeed")
}

fn format_session_label(id: &str, name: Option<&str>) -> String {
    match name {
        Some(n) => format!("{id} ({n})"),
        None => id.to_owned(),
    }
}

fn format_event_human(notif: &EventsNotification) -> String {
    let mut line = match &notif.event {
        DaemonEvent::SessionSpawned {
            session,
            timestamp_ms,
        } => {
            let label = format_session_label(session.id.as_str(), session.name.as_deref());
            format!(
                "[{timestamp_ms}] session.spawned {label} cmd={}",
                session.command.join(" ")
            )
        }
        DaemonEvent::SessionStatusChanged {
            session_id,
            name,
            previous,
            current,
            timestamp_ms,
        } => {
            let label = format_session_label(session_id.as_str(), name.as_deref());
            let mut s = format!(
                "[{timestamp_ms}] session.status_changed {label} {} -> {}",
                previous.state, current.state
            );
            if let Some(app) = &current.app {
                s.push_str(&format!(" app={app}"));
            }
            if let Some(msg) = &current.message {
                s.push_str(&format!(" message={msg:?}"));
            }
            s
        }
        DaemonEvent::SessionMetaUpdated {
            session_id,
            name,
            meta,
            labels,
            timestamp_ms,
        } => {
            let label = format_session_label(session_id.as_str(), name.as_deref());
            let mut s = format!("[{timestamp_ms}] session.meta_updated {label}");
            if let Some(kind) = &meta.agent_kind {
                s.push_str(&format!(" agent={kind}"));
            }
            if !meta.role.is_solo() {
                s.push_str(&format!(" role={}", meta.role));
            }
            if let Some(hash) = &meta.agent_session_hash {
                s.push_str(&format!(" hash={hash}"));
            }
            if let Some(task) = &meta.task_summary {
                s.push_str(&format!(" task={task:?}"));
            }
            if let Some(label_map) = labels {
                let pairs = label_map
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(",");
                s.push_str(&format!(" labels=[{pairs}]"));
            }
            s
        }
        DaemonEvent::SessionExited {
            session_id,
            name,
            exit_code,
            signal,
            timestamp_ms,
        } => {
            let label = format_session_label(session_id.as_str(), name.as_deref());
            match (exit_code, signal) {
                (Some(code), _) => format!("[{timestamp_ms}] session.exited {label} code={code}"),
                (None, Some(sig)) => {
                    format!("[{timestamp_ms}] session.exited {label} signal={sig}")
                }
                (None, None) => format!("[{timestamp_ms}] session.exited {label}"),
            }
        }
        DaemonEvent::SessionRemoved {
            session_id,
            name,
            timestamp_ms,
        } => {
            let label = format_session_label(session_id.as_str(), name.as_deref());
            format!("[{timestamp_ms}] session.removed {label}")
        }
    };

    if let Some(lagged) = notif.lagged {
        line.push_str(&format!(" (lagged={lagged})"));
    }
    line
}

fn parse_env_arg(raw: &str) -> Result<(String, String), String> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err(format!("invalid --env value {raw:?}: expected KEY=VALUE"));
    };
    if key.is_empty() {
        return Err(format!(
            "invalid --env value {raw:?}: environment variable key must not be empty"
        ));
    }
    if key.contains('\0') || value.contains('\0') {
        return Err(format!(
            "invalid --env value {raw:?}: NUL bytes are not allowed"
        ));
    }
    Ok((key.to_owned(), value.to_owned()))
}

fn emit_new_output(content: &str, emitted_bytes: &mut usize) -> std::io::Result<()> {
    let bytes = content.as_bytes();
    if bytes.len() > *emitted_bytes {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(&bytes[*emitted_bytes..])?;
        stdout.flush()?;
        *emitted_bytes = bytes.len();
    }
    Ok(())
}

fn exit_code_from_process(process: &ProcessState) -> ExitCode {
    match process {
        ProcessState::Exited {
            exit_code: Some(code),
            ..
        } => ExitCode::from((*code & 0xff) as u8),
        ProcessState::Exited {
            exit_code: None,
            signal: Some(sig),
            ..
        } => ExitCode::from(signal_exit_code(sig)),
        _ => ExitCode::FAILURE,
    }
}

fn signal_exit_code(signal_name: &str) -> u8 {
    let trimmed = signal_name.trim();
    if let Some((_, num_str)) = trimmed.rsplit_once(':')
        && let Ok(sig_num) = num_str.trim().parse::<u8>()
        && sig_num > 0
        && sig_num < 128
    {
        return 128 + sig_num;
    }
    match trimmed.to_ascii_uppercase().as_str() {
        "SIGHUP" => 129,
        "SIGINT" => 130,
        "SIGQUIT" => 131,
        "SIGKILL" => 137,
        "SIGTERM" => 143,
        _ => 1,
    }
}

#[cfg(test)]
fn format_process_column(process: &ProcessState) -> String {
    match process {
        ProcessState::Starting => "starting".to_owned(),
        ProcessState::Running { .. } => "running".to_owned(),
        ProcessState::Exited {
            exit_code: Some(code),
            ..
        } => format!("exited({code})"),
        ProcessState::Exited {
            signal: Some(sig), ..
        } => format!("signal({sig})"),
        ProcessState::Exited { .. } => "exited".to_owned(),
    }
}

#[cfg(test)]
fn format_sessions_table(sessions: &[wells_protocol::SessionInfo]) -> String {
    let headers = ["ID", "NAME", "STATE", "APP", "PID", "PROCESS", "COMMAND"];
    let mut rows: Vec<[String; 7]> = Vec::with_capacity(sessions.len());
    let mut widths = headers.map(str::len);

    for s in sessions {
        let row = [
            s.id.to_string(),
            s.name.clone().unwrap_or_else(|| "-".to_owned()),
            s.status.state.to_string(),
            s.status.app.clone().unwrap_or_else(|| "-".to_owned()),
            s.process
                .pid()
                .map(|p| p.to_string())
                .unwrap_or_else(|| "-".to_owned()),
            format_process_column(&s.process),
            s.command.join(" "),
        ];
        for (i, cell) in row.iter().enumerate() {
            if cell.len() > widths[i] {
                widths[i] = cell.len();
            }
        }
        rows.push(row);
    }

    let mut out = String::new();
    // Header
    out.push_str(&format!(
        "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {:<w5$}  {}\n",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        headers[5],
        headers[6],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
        w4 = widths[4],
        w5 = widths[5],
    ));
    // Rows
    for row in rows {
        out.push_str(&format!(
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {:<w5$}  {}\n",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            row[5],
            row[6],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
            w5 = widths[5],
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use wells_protocol::{
        AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, SessionId, SessionInfo,
    };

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
                    foreground: false,
                    launchd: false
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
    fn parses_launchd_install_and_uninstall_subcommands() {
        let install = Cli::try_parse_from([
            "wells",
            "server",
            "install-launchd",
            "--plist-path",
            "/tmp/x.plist",
            "--dry-run",
            "--json",
        ])
        .expect("install-launchd");
        match install.command {
            Some(Commands::Server {
                action:
                    ServerCommand::InstallLaunchd {
                        plist_path,
                        dry_run,
                        json,
                    },
            }) => {
                assert_eq!(plist_path, Some(PathBuf::from("/tmp/x.plist")));
                assert!(dry_run && json);
            }
            other => panic!("unexpected parse: {other:?}"),
        }

        let launchd_run =
            Cli::try_parse_from(std::iter::once("wells").chain(wells_core::LAUNCHD_PROGRAM_ARGS))
                .expect("plist ProgramArguments must parse");
        assert!(matches!(
            launchd_run.command,
            Some(Commands::Server {
                action: ServerCommand::Run {
                    daemonized: false,
                    foreground: true,
                    launchd: true
                }
            })
        ));

        let uninstall =
            Cli::try_parse_from(["wells", "server", "uninstall-launchd"]).expect("uninstall");
        assert!(matches!(
            uninstall.command,
            Some(Commands::Server {
                action: ServerCommand::UninstallLaunchd {
                    plist_path: None,
                    dry_run: false,
                    json: false
                }
            })
        ));
    }

    #[test]
    fn parses_session_subcommands_run_ls_kill_rm() {
        let run = Cli::try_parse_from([
            "wells",
            "run",
            "--bg",
            "--name",
            "worker-1",
            "--cwd",
            "/tmp",
            "--env",
            "FOO=bar",
            "-e",
            "NESTED=a=b",
            "--cols",
            "100",
            "--rows",
            "40",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            "echo hi; exit 42",
        ])
        .expect("parse wells run");
        match run.command {
            Some(Commands::Run {
                bg,
                name,
                cwd,
                env,
                cols,
                rows,
                json,
                command,
                ..
            }) => {
                assert!(bg);
                assert_eq!(name.as_deref(), Some("worker-1"));
                assert_eq!(cwd, Some(PathBuf::from("/tmp")));
                assert_eq!(env, vec!["FOO=bar", "NESTED=a=b"]);
                assert_eq!(cols, Some(100));
                assert_eq!(rows, Some(40));
                assert!(json);
                assert_eq!(command, vec!["/bin/sh", "-c", "echo hi; exit 42"]);
            }
            other => panic!("expected Run, got {other:?}"),
        }

        let ls = Cli::try_parse_from(["wells", "ls", "--running", "--json"]).expect("parse ls");
        assert!(matches!(
            ls.command,
            Some(Commands::Ls {
                running: true,
                ref labels,
                json: true
            }) if labels.is_empty()
        ));

        let kill = Cli::try_parse_from([
            "wells",
            "kill",
            "worker-1",
            "--grace-ms",
            "250",
            "--force",
            "--json",
        ])
        .expect("parse kill");
        assert!(matches!(
            kill.command,
            Some(Commands::Kill {
                target: Some(target),
                all: false,
                grace_ms: Some(250),
                force: true,
                json: true
            }) if target == "worker-1"
        ));

        let kill_all =
            Cli::try_parse_from(["wells", "kill", "--all", "--force"]).expect("parse kill --all");
        assert!(matches!(
            kill_all.command,
            Some(Commands::Kill {
                target: None,
                all: true,
                force: true,
                ..
            })
        ));
        assert!(Cli::try_parse_from(["wells", "kill"]).is_err());
        assert!(Cli::try_parse_from(["wells", "kill", "worker-1", "--all"]).is_err());

        let rm = Cli::try_parse_from(["wells", "rm", "worker-1", "--force", "--json"])
            .expect("parse rm");
        assert!(matches!(
            rm.command,
            Some(Commands::Rm {
                target,
                force: true,
                json: true
            }) if target == "worker-1"
        ));
    }

    #[test]
    fn parses_read_and_send_subcommands() {
        let read =
            Cli::try_parse_from(["wells", "read", "echo", "--lines", "20", "--raw", "--json"])
                .expect("parse read");
        assert!(matches!(
            read.command,
            Some(Commands::Read {
                target,
                lines: Some(20),
                raw: true,
                json: true
            }) if target == "echo"
        ));

        let read_short = Cli::try_parse_from(["wells", "read", "abc123", "-n", "5"])
            .expect("parse read short -n");
        assert!(matches!(
            read_short.command,
            Some(Commands::Read {
                target,
                lines: Some(5),
                raw: false,
                json: false
            }) if target == "abc123"
        ));

        let send_text = Cli::try_parse_from([
            "wells",
            "send",
            "echo",
            "hello world",
            "--no-enter",
            "--json",
        ])
        .expect("parse send text");
        assert!(matches!(
            send_text.command,
            Some(Commands::Send {
                target,
                text: Some(text),
                no_enter: true,
                keys,
                raw: false,
                re: None,
                json: true
            }) if target == "echo" && text == "hello world" && keys.is_empty()
        ));

        let send_comma_keys = Cli::try_parse_from([
            "wells", "send", "sleeper", "--keys", "up,enter", "--keys", "ctrl-c",
        ])
        .expect("parse send keys");
        assert!(matches!(
            send_comma_keys.command,
            Some(Commands::Send {
                target,
                text: None,
                no_enter: false,
                keys,
                raw: false,
                re: None,
                json: false
            }) if target == "sleeper" && keys == vec!["up", "enter", "ctrl-c"]
        ));
    }

    #[test]
    fn parses_report_subcommand_and_resolves_target() {
        let explicit = Cli::try_parse_from([
            "wells",
            "report",
            "--target",
            "worker-1",
            "--state",
            "needs_you",
            "--app",
            "claude",
            "--message",
            "Approve rm?",
            "--json",
        ])
        .expect("parse report with explicit target and needs_you alias");
        assert!(matches!(
            explicit.command,
            Some(Commands::Report {
                target: Some(target),
                state: AgentState::Blocked,
                app: Some(app),
                message: Some(message),
                json: true,
                ..
            }) if target == "worker-1" && app == "claude" && message == "Approve rm?"
        ));

        let implicit = Cli::try_parse_from(["wells", "report", "--state", "DONE"])
            .expect("parse report without --target");
        assert!(matches!(
            implicit.command,
            Some(Commands::Report {
                target: None,
                state: AgentState::Done,
                app: None,
                message: None,
                json: false,
                ..
            })
        ));

        // Invalid state is rejected by clap via AgentState::from_str.
        assert!(Cli::try_parse_from(["wells", "report", "--state", "invalid"]).is_err());

        // Target resolution: explicit wins over env, env used when explicit omitted, empty/missing fails.
        assert_eq!(
            resolve_report_target(Some("worker-1".into()), Some("env-id".into()))
                .expect("explicit"),
            "worker-1"
        );
        assert_eq!(
            resolve_report_target(None, Some("ab12cd34".into())).expect("env fallback"),
            "ab12cd34"
        );
        assert!(resolve_report_target(None, None).is_err());
        assert!(resolve_report_target(None, Some("   ".into())).is_err());
        assert!(resolve_report_target(Some("  ".into()), Some("ab12cd34".into())).is_err());
    }

    #[test]
    fn parse_env_arg_validates_key_value_pairs() {
        assert_eq!(
            parse_env_arg("FOO=bar").expect("valid pair"),
            ("FOO".to_owned(), "bar".to_owned())
        );
        assert_eq!(
            parse_env_arg("URL=https://a.test?x=1&y=2").expect("value containing ="),
            ("URL".to_owned(), "https://a.test?x=1&y=2".to_owned())
        );
        assert_eq!(
            parse_env_arg("EMPTY=").expect("empty value allowed"),
            ("EMPTY".to_owned(), String::new())
        );

        assert!(parse_env_arg("MISSING_EQUALS").is_err());
        assert!(parse_env_arg("=value_without_key").is_err());
        assert!(parse_env_arg("").is_err());
        assert!(parse_env_arg("BAD\0KEY=1").is_err());
        assert!(parse_env_arg("KEY=BAD\0VAL").is_err());
    }

    #[test]
    fn signal_exit_code_handles_names_and_macos_strsignal() {
        assert_eq!(signal_exit_code("SIGKILL"), 137);
        assert_eq!(signal_exit_code("Killed: 9"), 137);
        assert_eq!(signal_exit_code("SIGTERM"), 143);
        assert_eq!(signal_exit_code("Terminated: 15"), 143);
        assert_eq!(signal_exit_code("SIGINT"), 130);
        assert_eq!(signal_exit_code("UnknownSignal"), 1);
    }

    #[test]
    fn formats_aligned_sessions_table() {
        let sessions = vec![SessionInfo {
            id: SessionId::new("ab12cd34"),
            address: Some("t1".to_owned()),
            name: Some("worker".to_owned()),
            labels: BTreeMap::new(),
            command: vec!["/bin/sh".to_owned(), "-c".to_owned(), "sleep 10".to_owned()],
            cwd: "/tmp".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1_700_000_000_000,
            process: ProcessState::Running { pid: 5555 },
            status: AgentStatus {
                state: AgentState::Idle,
                app: None,
                message: None,
                updated_at_ms: 1_700_000_000_000,
                attention: None,
            },
            meta: wells_protocol::SessionMeta::default(),
        }];

        let rendered = format_sessions_table(&sessions);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("ID"));
        assert!(lines[0].contains("NAME"));
        assert!(lines[0].contains("STATE"));
        assert!(lines[0].contains("APP"));
        assert!(lines[0].contains("PID"));
        assert!(lines[0].contains("PROCESS"));
        assert!(lines[0].contains("COMMAND"));
        assert!(lines[1].contains("ab12cd34"));
        assert!(lines[1].contains("worker"));
        assert!(lines[1].contains("5555"));
        assert!(lines[1].contains("running"));
        assert!(lines[1].contains("/bin/sh -c sleep 10"));
    }

    #[test]
    fn parses_events_and_wait_subcommands() {
        let ev_default = Cli::try_parse_from(["wells", "events"]).expect("parse wells events");
        assert!(matches!(
            ev_default.command,
            Some(Commands::Events {
                target: None,
                json: false
            })
        ));

        let ev_filtered =
            Cli::try_parse_from(["wells", "events", "--json", "--target", "worker-1"])
                .expect("parse wells events with target");
        assert!(matches!(
            ev_filtered.command,
            Some(Commands::Events {
                target: Some(target),
                json: true
            }) if target == "worker-1"
        ));

        let wait_default =
            Cli::try_parse_from(["wells", "wait", "worker-1"]).expect("parse wells wait defaults");
        match wait_default.command {
            Some(Commands::Wait {
                target,
                states,
                timeout,
                json,
            }) => {
                assert_eq!(target, "worker-1");
                assert!(states.is_empty());
                assert_eq!(
                    normalize_wait_states(states),
                    DEFAULT_WAIT_CONDITIONS.to_vec()
                );
                assert_eq!(timeout, None);
                assert!(!json);
            }
            other => panic!("expected Wait, got {other:?}"),
        }

        let wait_full = Cli::try_parse_from([
            "wells",
            "wait",
            "worker-1",
            "--state",
            "blocked,done",
            "--state",
            "needs_you,exited",
            "--timeout",
            "1.5",
            "--json",
        ])
        .expect("parse wells wait with comma and repeated states");
        match wait_full.command {
            Some(Commands::Wait {
                target,
                states,
                timeout,
                json,
            }) => {
                assert_eq!(target, "worker-1");
                assert_eq!(
                    states,
                    vec![
                        WaitCondition::Blocked,
                        WaitCondition::Done,
                        WaitCondition::Blocked,
                        WaitCondition::Exited,
                    ]
                );
                assert_eq!(parse_timeout_secs(timeout).expect("timeout"), Some(1_500));
                assert!(json);
            }
            other => panic!("expected Wait, got {other:?}"),
        }

        // Invalid wait condition is rejected by clap.
        assert!(Cli::try_parse_from(["wells", "wait", "worker-1", "--state", "bogus"]).is_err());
    }

    #[test]
    fn parse_timeout_secs_validates_bounds_and_converts_to_ms() {
        assert_eq!(parse_timeout_secs(None).expect("none"), None);
        assert_eq!(parse_timeout_secs(Some(0.0)).expect("zero"), Some(0));
        assert_eq!(parse_timeout_secs(Some(0.4)).expect("0.4s"), Some(400));
        assert_eq!(parse_timeout_secs(Some(5.0)).expect("5s"), Some(5_000));
        assert_eq!(
            parse_timeout_secs(Some(0.0001)).expect("sub-ms clamps to 1ms"),
            Some(1)
        );
        assert!(parse_timeout_secs(Some(-0.5)).is_err());
        assert!(parse_timeout_secs(Some(f64::NAN)).is_err());
        assert!(parse_timeout_secs(Some(f64::INFINITY)).is_err());
    }

    #[test]
    fn formats_events_as_ndjson_and_human_lines() {
        let sid = SessionId::new("ab12cd34");
        let notif = EventsNotification {
            event: DaemonEvent::SessionStatusChanged {
                session_id: sid.clone(),
                name: Some("worker".to_owned()),
                previous: AgentStatus {
                    state: AgentState::Working,
                    app: Some("claude".to_owned()),
                    message: None,
                    updated_at_ms: 100,
                    attention: None,
                },
                current: AgentStatus {
                    state: AgentState::Blocked,
                    app: Some("claude".to_owned()),
                    message: Some("Approve?".to_owned()),
                    updated_at_ms: 200,
                    attention: None,
                },
                timestamp_ms: 200,
            },
            lagged: Some(3),
        };

        let ndjson = format_event_json(&notif);
        assert!(!ndjson.contains('\n'));
        let parsed: serde_json::Value = serde_json::from_str(&ndjson).expect("valid event json");
        assert_eq!(parsed["event"].as_str(), Some("session_status_changed"));
        assert_eq!(parsed["session_id"].as_str(), Some("ab12cd34"));
        assert_eq!(parsed["previous"]["state"].as_str(), Some("working"));
        assert_eq!(parsed["current"]["state"].as_str(), Some("blocked"));
        assert_eq!(parsed["lagged"].as_u64(), Some(3));
        // Also deserializes directly back into DaemonEvent.
        let round_trip: DaemonEvent =
            serde_json::from_str(&ndjson).expect("deserialize DaemonEvent");
        assert_eq!(round_trip, notif.event);

        let human = format_event_human(&notif);
        assert!(human.contains("[200]"));
        assert!(human.contains("session.status_changed"));
        assert!(human.contains("ab12cd34 (worker)"));
        assert!(human.contains("working -> blocked"));
        assert!(human.contains("app=claude"));
        assert!(human.contains("Approve?"));
        assert!(human.contains("(lagged=3)"));
    }

    #[test]
    fn parses_attach_subcommand() {
        let default_attach =
            Cli::try_parse_from(["wells", "attach", "agent1"]).expect("parse default attach");
        assert!(matches!(
            default_attach.command,
            Some(Commands::Attach { target, detach_key })
                if target == "agent1" && detach_key == attach::DEFAULT_DETACH_KEY
        ));

        let custom_attach =
            Cli::try_parse_from(["wells", "attach", "agent1", "--detach-key", "ctrl-]"])
                .expect("parse attach with custom detach key");
        assert!(matches!(
            custom_attach.command,
            Some(Commands::Attach { target, detach_key })
                if target == "agent1" && detach_key == "ctrl-]"
        ));

        // Target is required.
        assert!(Cli::try_parse_from(["wells", "attach"]).is_err());
    }

    #[test]
    fn parses_hooks_subcommands() {
        let print_default =
            Cli::try_parse_from(["wells", "hooks", "print", "claude"]).expect("parse hooks print");
        assert!(matches!(
            print_default.command,
            Some(Commands::Hooks {
                action: HooksCommand::Print {
                    agent: hooks::AgentPreset::Claude,
                    wells_bin: None,
                }
            })
        ));

        let print_custom = Cli::try_parse_from([
            "wells",
            "hooks",
            "print",
            "claude",
            "--wells-bin",
            "/usr/local/bin/wells",
        ])
        .expect("parse hooks print with --wells-bin");
        assert!(matches!(
            print_custom.command,
            Some(Commands::Hooks {
                action: HooksCommand::Print {
                    agent: hooks::AgentPreset::Claude,
                    wells_bin: Some(bin),
                }
            }) if bin == "/usr/local/bin/wells"
        ));

        let install = Cli::try_parse_from([
            "wells",
            "hooks",
            "install",
            "claude",
            "--settings-path",
            "/tmp/claude/settings.json",
            "--wells-bin",
            "/opt/wells",
            "--dry-run",
            "--json",
        ])
        .expect("parse hooks install");
        assert!(matches!(
            install.command,
            Some(Commands::Hooks {
                action: HooksCommand::Install {
                    agent: hooks::AgentPreset::Claude,
                    settings_path: Some(path),
                    wells_bin: Some(bin),
                    dry_run: true,
                    json: true,
                }
            }) if path == std::path::Path::new("/tmp/claude/settings.json") && bin == "/opt/wells"
        ));

        let test_default =
            Cli::try_parse_from(["wells", "hooks", "test"]).expect("parse hooks test");
        assert!(matches!(
            test_default.command,
            Some(Commands::Hooks {
                action: HooksCommand::Test { json: false }
            })
        ));

        let test_json = Cli::try_parse_from(["wells", "hooks", "test", "--json"])
            .expect("parse hooks test --json");
        assert!(matches!(
            test_json.command,
            Some(Commands::Hooks {
                action: HooksCommand::Test { json: true }
            })
        ));

        // All 6 multi-agent presets parse cleanly.
        for (raw, expected) in [
            ("claude", hooks::AgentPreset::Claude),
            ("codex", hooks::AgentPreset::Codex),
            ("gemini", hooks::AgentPreset::Gemini),
            ("opencode", hooks::AgentPreset::Opencode),
            ("cursor", hooks::AgentPreset::Cursor),
            ("agy", hooks::AgentPreset::Agy),
        ] {
            let parsed = Cli::try_parse_from(["wells", "hooks", "print", raw])
                .expect("parse multi-agent hooks print");
            assert!(matches!(
                parsed.command,
                Some(Commands::Hooks {
                    action: HooksCommand::Print { agent, .. }
                }) if agent == expected
            ));
        }

        let ingest = Cli::try_parse_from([
            "wells",
            "hooks",
            "ingest",
            "--state",
            "blocked",
            "--app",
            "claude",
            "--message",
            "Needs attention",
            "--json",
        ])
        .expect("parse hooks ingest");
        assert!(matches!(
            ingest.command,
            Some(Commands::Hooks {
                action: HooksCommand::Ingest {
                    target: None,
                    state: AgentState::Blocked,
                    app: Some(app),
                    message: Some(msg),
                    session_hash: None,
                    json: true,
                }
            }) if app == "claude" && msg == "Needs attention"
        ));

        // Unknown agent preset is rejected by clap.
        assert!(Cli::try_parse_from(["wells", "hooks", "print", "unknown-agent"]).is_err());
        assert!(Cli::try_parse_from(["wells", "hooks", "install", "unknown-agent"]).is_err());
    }

    #[test]
    fn parses_skill_subcommands() {
        let print_cmd =
            Cli::try_parse_from(["wells", "skill", "print"]).expect("parse skill print");
        assert!(matches!(
            print_cmd.command,
            Some(Commands::Skill {
                action: skill::SkillCommand::Print {
                    file: None,
                    all: false
                }
            })
        ));

        let install_default =
            Cli::try_parse_from(["wells", "skill", "install"]).expect("parse skill install");
        assert!(matches!(
            install_default.command,
            Some(Commands::Skill {
                action: skill::SkillCommand::Install {
                    target: skill::SkillTarget::All,
                    dir: None,
                    dry_run: false,
                    json: false,
                }
            })
        ));

        let install_custom = Cli::try_parse_from([
            "wells",
            "skill",
            "install",
            "--target",
            "agy",
            "--dir",
            "/tmp/my-skills",
            "--dry-run",
            "--json",
        ])
        .expect("parse skill install custom");
        assert!(matches!(
            install_custom.command,
            Some(Commands::Skill {
                action: skill::SkillCommand::Install {
                    target: skill::SkillTarget::Agy,
                    dir: Some(dir),
                    dry_run: true,
                    json: true,
                }
            }) if dir == std::path::Path::new("/tmp/my-skills")
        ));

        let status_cmd =
            Cli::try_parse_from(["wells", "skill", "status", "--target", "codex", "--json"])
                .expect("parse skill status");
        assert!(matches!(
            status_cmd.command,
            Some(Commands::Skill {
                action: skill::SkillCommand::Status {
                    target: skill::SkillTarget::Codex,
                    dir: None,
                    json: true,
                    ..
                }
            })
        ));

        assert!(Cli::try_parse_from(["wells", "skill", "install", "--target", "nope"]).is_err());
    }

    #[test]
    fn parses_ui_subcommand_and_tui_alias() {
        let ui = Cli::try_parse_from(["wells", "ui"]).expect("parse wells ui");
        assert!(matches!(ui.command, Some(Commands::Ui)));
        assert!(ui.autostart_enabled());

        let tui =
            Cli::try_parse_from(["wells", "--no-autostart", "tui"]).expect("parse wells tui alias");
        assert!(matches!(tui.command, Some(Commands::Ui)));
        assert!(!tui.autostart_enabled());

        let with_socket = Cli::try_parse_from(["wells", "--socket", "/tmp/custom.sock", "ui"])
            .expect("parse wells ui with --socket");
        assert!(matches!(with_socket.command, Some(Commands::Ui)));
        assert_eq!(
            with_socket.socket.as_deref(),
            Some(std::path::Path::new("/tmp/custom.sock"))
        );
    }

    #[test]
    fn parses_machine_subcommands() {
        let add = Cli::try_parse_from([
            "wells",
            "machine",
            "add",
            "alice@gpu-01.internal",
            "--name",
            "gpu01",
            "--port",
            "2222",
            "--remote-socket",
            "/tmp/wells-501/daemon.sock",
            "--local-socket",
            "/tmp/w-test/m-gpu01.sock",
            "--json",
        ])
        .expect("parse machine add");
        assert!(matches!(
            add.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Add {
                    host: Some(host),
                    from_ssh: None,
                    ssh_config: None,
                    name: Some(alias),
                    port: Some(2222),
                    remote_socket: Some(remote),
                    local_socket: Some(local),
                    transport_cmd,
                    json: true,
                }
            }) if host == "alice@gpu-01.internal"
                && alias == "gpu01"
                && remote == "/tmp/wells-501/daemon.sock"
                && local == std::path::Path::new("/tmp/w-test/m-gpu01.sock")
                && transport_cmd.is_empty()
        ));

        let add_with_transport = Cli::try_parse_from([
            "wells",
            "machine",
            "add",
            "dev@ctr.internal",
            "--name",
            "ctr",
            "--transport-cmd",
            "docker",
            "--transport-cmd",
            "exec",
            "--transport-cmd",
            "-i",
            "--transport-cmd",
            "dev-ctr",
            "--transport-cmd",
            "wells",
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
        ])
        .expect("parse machine add --transport-cmd");
        assert!(matches!(
            add_with_transport.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Add {
                    transport_cmd,
                    ..
                }
            }) if transport_cmd == vec!["docker", "exec", "-i", "dev-ctr", "wells", "transport", "stdio"]
        ));

        let transport_stdio =
            Cli::try_parse_from(["wells", "transport", "stdio"]).expect("parse transport stdio");
        assert!(matches!(
            transport_stdio.command,
            Some(Commands::Transport {
                action: transport::TransportCommand::Stdio
            })
        ));

        let exec_cmd = Cli::try_parse_from([
            "wells",
            "exec",
            "--machine",
            "ctr",
            "--cwd",
            "/tmp",
            "--env",
            "A=1",
            "--timeout-ms",
            "2500",
            "--json",
            "--",
            "/bin/echo",
            "-n",
            "hi",
        ])
        .expect("parse wells exec");
        assert!(matches!(
            exec_cmd.command,
            Some(Commands::Exec {
                machine: Some(m),
                transport_cmd,
                cwd: Some(dir),
                env,
                timeout_ms: Some(2500),
                json: true,
                command,
            }) if m == "ctr"
                && transport_cmd.is_empty()
                && dir == std::path::Path::new("/tmp")
                && env == vec!["A=1"]
                && command == vec!["/bin/echo", "-n", "hi"]
        ));

        let discover = Cli::try_parse_from([
            "wells",
            "machine",
            "discover",
            "--ssh-config",
            "/tmp/fake_ssh_config",
            "--json",
        ])
        .expect("parse machine discover");
        assert!(matches!(
            discover.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Discover {
                    ssh_config: Some(cfg),
                    json: true,
                }
            }) if cfg == std::path::Path::new("/tmp/fake_ssh_config")
        ));

        let add_from_ssh = Cli::try_parse_from([
            "wells",
            "machine",
            "add",
            "--from-ssh",
            "gpu-box",
            "--name",
            "gpu",
            "--json",
        ])
        .expect("parse machine add --from-ssh");
        assert!(matches!(
            add_from_ssh.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Add {
                    host: None,
                    from_ssh: Some(ssh_alias),
                    name: Some(alias),
                    json: true,
                    ..
                }
            }) if ssh_alias == "gpu-box" && alias == "gpu"
        ));

        let rename =
            Cli::try_parse_from(["wells", "machine", "rename", "gpu01", "gpu-prod", "--json"])
                .expect("parse machine rename");
        assert!(matches!(
            rename.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Rename {
                    old_alias,
                    new_alias,
                    json: true,
                }
            }) if old_alias == "gpu01" && new_alias == "gpu-prod"
        ));

        let login = Cli::try_parse_from([
            "wells",
            "machine",
            "login",
            "gpu01",
            "--no-tunnel",
            "--timeout",
            "5",
            "--json",
        ])
        .expect("parse machine login");
        assert!(matches!(
            login.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Login {
                    alias,
                    interactive: false,
                    no_tunnel: true,
                    timeout: 5,
                    json: true,
                }
            }) if alias == "gpu01"
        ));

        let check = Cli::try_parse_from(["wells", "machine", "check", "gpu01", "--json"])
            .expect("parse machine check");
        assert!(matches!(
            check.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Check {
                    alias,
                    json: true,
                    ..
                }
            }) if alias == "gpu01"
        ));

        let upgrade = Cli::try_parse_from([
            "wells",
            "machine",
            "upgrade",
            "gpu01",
            "--dry-run",
            "--upgrade-cmd",
            "wells server stop && wells server start",
            "--json",
        ])
        .expect("parse machine upgrade");
        assert!(matches!(
            upgrade.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Upgrade {
                    alias,
                    dry_run: true,
                    upgrade_cmd: Some(cmd),
                    force: false,
                    json: true,
                    ..
                }
            }) if alias == "gpu01" && cmd == "wells server stop && wells server start"
        ));

        let remove_alias = Cli::try_parse_from(["wells", "machine", "remove", "gpu01", "--json"])
            .expect("parse machine remove alias");
        assert!(matches!(
            remove_alias.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Rm { alias, json: true }
            }) if alias == "gpu01"
        ));

        let ls =
            Cli::try_parse_from(["wells", "machine", "ls", "--json"]).expect("parse machine ls");
        assert!(matches!(
            ls.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Ls { json: true }
            })
        ));

        let rm = Cli::try_parse_from(["wells", "machine", "rm", "gpu01", "--json"])
            .expect("parse machine rm");
        assert!(matches!(
            rm.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Rm { alias, json: true }
            }) if alias == "gpu01"
        ));

        let connect = Cli::try_parse_from(["wells", "machine", "connect", "gpu01"])
            .expect("parse machine connect");
        assert!(matches!(
            connect.command,
            Some(Commands::Machine {
                action: machine::MachineCommand::Connect {
                    alias,
                    daemonized: false,
                }
            }) if alias == "gpu01"
        ));
    }

    #[test]
    fn resolves_parent_session_id_with_explicit_override_and_no_parent() {
        assert_eq!(
            resolve_parent_session_id(None, false, Some("lead0001".into())),
            Some(SessionId::new("lead0001"))
        );
        assert_eq!(
            resolve_parent_session_id(Some("manual99".into()), false, Some("lead0001".into())),
            Some(SessionId::new("manual99"))
        );
        assert_eq!(
            resolve_parent_session_id(Some("manual99".into()), true, Some("lead0001".into())),
            None
        );
        assert_eq!(
            resolve_parent_session_id(None, false, Some("   ".into())),
            None
        );
    }

    #[test]
    fn parses_f15_run_report_bind_hash_and_agents_ls_flags() {
        let run = Cli::try_parse_from([
            "wells",
            "run",
            "--bg",
            "--name",
            "w1",
            "--agent",
            "claude",
            "--team",
            "core",
            "--team-id",
            "t-1",
            "--role",
            "worker",
            "--parent",
            "lead01",
            "--task",
            "Implement F15",
            "--session-hash",
            "sess_123456",
            "--",
            "claude",
        ])
        .expect("parse wells run with f15 flags");
        assert!(matches!(
            run.command,
            Some(Commands::Run {
                bg: true,
                agent: Some(AgentKind::Claude),
                team: Some(ref t),
                team_id: Some(ref tid),
                role: Some(TeamRole::Worker),
                parent: Some(ref p),
                no_parent: false,
                task: Some(ref task),
                session_hash: Some(ref hash),
                ..
            }) if t == "core" && tid == "t-1" && p == "lead01" && task == "Implement F15" && hash == "sess_123456"
        ));

        let report = Cli::try_parse_from([
            "wells",
            "report",
            "--target",
            "w1",
            "--state",
            "working",
            "--session-hash",
            "sess_999999",
            "--task",
            "Running tests",
        ])
        .expect("parse wells report with hash and task");
        assert!(matches!(
            report.command,
            Some(Commands::Report {
                session_hash: Some(ref hash),
                task: Some(ref task),
                ..
            }) if hash == "sess_999999" && task == "Running tests"
        ));

        let bind = Cli::try_parse_from([
            "wells",
            "session",
            "bind-hash",
            "w1",
            "sess_bind01",
            "--json",
        ])
        .expect("parse wells session bind-hash");
        assert!(matches!(
            bind.command,
            Some(Commands::Session {
                action: SessionCommand::BindHash {
                    ref target,
                    ref hash,
                    json: true,
                }
            }) if target == "w1" && hash == "sess_bind01"
        ));

        let agents =
            Cli::try_parse_from(["wells", "agents", "ls", "--json"]).expect("parse agents ls");
        assert!(matches!(
            agents.command,
            Some(Commands::Agents {
                action: AgentsCommand::Ls { json: true }
            })
        ));
    }

    #[test]
    fn parses_report_choices_attention_and_reply_subcommands() {
        let report = Cli::try_parse_from([
            "wells",
            "report",
            "--target",
            "w1",
            "--state",
            "needs_you",
            "--message",
            "Approve deploy?",
            "--choice",
            "y",
            "--choice",
            "n",
        ])
        .expect("parse report with choices");
        assert!(matches!(
            report.command,
            Some(Commands::Report {
                state: AgentState::Blocked,
                ref choices,
                ..
            }) if choices == &vec!["y".to_owned(), "n".to_owned()]
        ));

        let attn = Cli::try_parse_from(["wells", "attention", "--team", "alpha", "--json"])
            .expect("parse attention");
        assert!(matches!(
            attn.command,
            Some(Commands::Attention {
                team: Some(ref team),
                json: true,
            }) if team == "alpha"
        ));

        let reply = Cli::try_parse_from(["wells", "reply", "w1", "y", "--no-enter", "--json"])
            .expect("parse reply");
        assert!(matches!(
            reply.command,
            Some(Commands::Reply {
                ref target,
                ref text,
                no_enter: true,
                json: true,
            }) if target == "w1" && text == "y"
        ));
    }

    #[test]
    fn core_and_harness_agree_on_macos_socket_path_limit() {
        assert_eq!(
            wells_core::MACOS_SUN_PATH_LIMIT,
            wells_test_harness::MACOS_SUN_PATH_LIMIT
        );
    }

    #[test]
    fn parses_run_ls_and_label_flags_and_validates_label_args() {
        let run = Cli::try_parse_from([
            "wells",
            "run",
            "--bg",
            "--label",
            "role=worker",
            "-l",
            "env=dev",
            "--",
            "/bin/sh",
            "-c",
            "sleep 1",
        ])
        .expect("parse run with labels");
        assert!(matches!(
            run.command,
            Some(Commands::Run {
                bg: true,
                ref labels,
                ..
            }) if labels == &vec!["role=worker".to_owned(), "env=dev".to_owned()]
        ));

        let ls = Cli::try_parse_from(["wells", "ls", "--label", "env=dev", "-l", "role", "--json"])
            .expect("parse ls with labels");
        assert!(matches!(
            ls.command,
            Some(Commands::Ls {
                running: false,
                ref labels,
                json: true,
            }) if labels == &vec!["env=dev".to_owned(), "role".to_owned()]
        ));

        let lbl_flags = Cli::try_parse_from([
            "wells",
            "label",
            "t1",
            "--set",
            "stage=qa",
            "--set",
            "team=core",
            "--rm",
            "env",
            "--json",
        ])
        .expect("parse label flags");
        match lbl_flags.command {
            Some(Commands::Label {
                target,
                set,
                rm,
                json,
                extra,
            }) => {
                assert_eq!(target, "t1");
                assert!(json);
                let (set_map, rm_keys) =
                    parse_label_command_args(&set, &rm, &extra).expect("valid label flags");
                assert_eq!(set_map.get("stage").map(String::as_str), Some("qa"));
                assert_eq!(set_map.get("team").map(String::as_str), Some("core"));
                assert_eq!(rm_keys, vec!["env".to_owned()]);
            }
            other => panic!("expected Label, got {other:?}"),
        }

        let lbl_pos = Cli::try_parse_from(["wells", "label", "local:t2", "set", "env=prod"])
            .expect("parse label positional set");
        match lbl_pos.command {
            Some(Commands::Label {
                target,
                set,
                rm,
                extra,
                ..
            }) => {
                assert_eq!(target, "local:t2");
                let (set_map, rm_keys) =
                    parse_label_command_args(&set, &rm, &extra).expect("valid positional set");
                assert_eq!(set_map.get("env").map(String::as_str), Some("prod"));
                assert!(rm_keys.is_empty());
            }
            other => panic!("expected Label, got {other:?}"),
        }

        // Validation failure branches.
        assert!(parse_label_command_args(&[], &[], &[]).is_err());
        assert!(
            parse_label_command_args(&["env=dev".into()], &["env".into()], &[]).is_err(),
            "conflicting set+rm must error"
        );
        assert!(
            parse_label_command_args(&["no_equals".into()], &[], &[]).is_err(),
            "missing '=' must error"
        );
        assert!(
            parse_label_command_args(&[], &[], &["bogus".into(), "a=b".into()]).is_err(),
            "unknown positional action must error"
        );
    }

    #[test]
    fn cli_parses_deliver_and_deliver_cancel_flags() {
        let parsed = Cli::try_parse_from([
            "wells",
            "deliver",
            "local:t1",
            "echo AUTO",
            "--no-enter",
            "--timeout-ms",
            "2500",
            "--quiet-ms",
            "1200",
            "--idempotency-key",
            "evt-42",
            "--allow-while-blocked",
            "--json",
        ])
        .expect("parse deliver");
        match parsed.command {
            Some(Commands::Deliver {
                target,
                text,
                no_enter,
                timeout_ms,
                quiet_ms,
                idempotency_key,
                allow_while_blocked,
                json,
            }) => {
                assert_eq!(target, "local:t1");
                assert_eq!(text, "echo AUTO");
                assert!(no_enter);
                assert_eq!(timeout_ms, Some(2_500));
                assert_eq!(quiet_ms, Some(1_200));
                assert_eq!(idempotency_key.as_deref(), Some("evt-42"));
                assert!(allow_while_blocked);
                assert!(json);
            }
            other => panic!("expected Deliver, got {other:?}"),
        }

        let cancel = Cli::try_parse_from([
            "wells",
            "deliver-cancel",
            "t1",
            "--delivery-id",
            "dlv-9",
            "--json",
        ])
        .expect("parse deliver-cancel");
        match cancel.command {
            Some(Commands::DeliverCancel {
                target,
                delivery_id,
                json,
            }) => {
                assert_eq!(target, "t1");
                assert_eq!(delivery_id.as_deref(), Some("dlv-9"));
                assert!(json);
            }
            other => panic!("expected DeliverCancel, got {other:?}"),
        }

        assert_eq!(delivery_exit_code(DeliveryStatus::Sent), ExitCode::SUCCESS);
        assert_eq!(
            delivery_exit_code(DeliveryStatus::Queued),
            ExitCode::SUCCESS
        );
        assert_eq!(
            delivery_exit_code(DeliveryStatus::DuplicateIgnored),
            ExitCode::SUCCESS
        );
        assert_eq!(
            delivery_exit_code(DeliveryStatus::TimedOut),
            ExitCode::from(EXIT_CODE_TIMEOUT)
        );
        assert_eq!(
            delivery_exit_code(DeliveryStatus::BlockedRefused),
            ExitCode::FAILURE
        );
        assert_eq!(
            delivery_exit_code(DeliveryStatus::Cancelled),
            ExitCode::FAILURE
        );
    }

    #[test]
    fn cli_parses_supervise_cancel_and_parent_notify_flags() {
        let sup = Cli::try_parse_from([
            "wells",
            "supervise",
            "t2",
            "t3",
            "--parent",
            "t1",
            "--any",
            "--state",
            "exited,needs_you",
            "--match-regex",
            "READY\\d+",
            "--timeout-ms",
            "5000",
            "--report-interval-ms",
            "500",
            "--interrupt-on-timeout",
            "--interrupt-grace-ms",
            "200",
            "--no-notify-parent",
            "--id",
            "sup-99",
            "--json",
        ])
        .expect("parse supervise");
        match sup.command {
            Some(Commands::Supervise {
                targets,
                parent,
                any,
                states,
                match_text,
                match_regex,
                timeout_ms,
                report_interval_ms,
                interrupt_on_timeout,
                interrupt_grace_ms,
                no_notify_parent,
                supervision_id,
                json,
                ..
            }) => {
                assert_eq!(targets, vec!["t2", "t3"]);
                assert_eq!(parent.as_deref(), Some("t1"));
                assert!(any);
                assert_eq!(states, vec![WaitCondition::Exited, WaitCondition::Blocked]);
                assert!(match_text.is_none());
                assert_eq!(match_regex.as_deref(), Some("READY\\d+"));
                assert_eq!(timeout_ms, Some(5000));
                assert_eq!(report_interval_ms, Some(500));
                assert!(interrupt_on_timeout);
                assert_eq!(interrupt_grace_ms, Some(200));
                assert!(no_notify_parent);
                assert_eq!(supervision_id.as_deref(), Some("sup-99"));
                assert!(json);
            }
            other => panic!("expected Supervise, got {other:?}"),
        }

        // Conflicting --match and --match-regex rejected by clap.
        assert!(
            Cli::try_parse_from([
                "wells",
                "supervise",
                "t2",
                "--match",
                "a",
                "--match-regex",
                "b"
            ])
            .is_err()
        );
        // Conflicting --notify-parent and --no-notify-parent rejected by clap.
        assert!(
            Cli::try_parse_from([
                "wells",
                "supervise",
                "t2",
                "--notify-parent",
                "--no-notify-parent",
            ])
            .is_err()
        );

        let cancel = Cli::try_parse_from([
            "wells",
            "supervise-cancel",
            "--id",
            "sup-99",
            "--interrupt",
            "--grace-ms",
            "150",
            "--force",
            "--json",
        ])
        .expect("parse supervise-cancel");
        match cancel.command {
            Some(Commands::SuperviseCancel {
                supervision_id,
                interrupt,
                grace_ms,
                force,
                json,
            }) => {
                assert_eq!(supervision_id.as_deref(), Some("sup-99"));
                assert!(interrupt);
                assert_eq!(grace_ms, Some(150));
                assert!(force);
                assert!(json);
            }
            other => panic!("expected SuperviseCancel, got {other:?}"),
        }

        let pn = Cli::try_parse_from([
            "wells",
            "parent-notify",
            "t1",
            "--off",
            "--quiet-ms",
            "2500",
            "--json",
        ])
        .expect("parse parent-notify");
        match pn.command {
            Some(Commands::ParentNotify {
                target,
                on,
                off,
                quiet_ms,
                json,
            }) => {
                assert_eq!(target.as_deref(), Some("t1"));
                assert!(!on);
                assert!(off);
                assert_eq!(quiet_ms, Some(2500));
                assert!(json);
            }
            other => panic!("expected ParentNotify, got {other:?}"),
        }
        assert!(Cli::try_parse_from(["wells", "parent-notify", "t1", "--on", "--off"]).is_err());
    }

    #[test]
    fn cli_parses_file_subcommands_and_rejects_conflicting_flags() {
        let read_cli = Cli::try_parse_from([
            "wells",
            "file",
            "read",
            "/tmp/a.txt",
            "--machine",
            "box",
            "--cwd",
            "/tmp",
            "--offset",
            "10",
            "--limit",
            "64",
            "--timeout-ms",
            "5000",
            "--json",
        ])
        .expect("parse file read");
        match read_cli.command {
            Some(Commands::File {
                action:
                    files::FileCommand::Read {
                        path,
                        machine,
                        cwd,
                        offset,
                        limit,
                        timeout_ms,
                        json,
                        ..
                    },
            }) => {
                assert_eq!(path, "/tmp/a.txt");
                assert_eq!(machine.as_deref(), Some("box"));
                assert_eq!(cwd.as_deref(), Some(std::path::Path::new("/tmp")));
                assert_eq!(offset, 10);
                assert_eq!(limit, Some(64));
                assert_eq!(timeout_ms, Some(5000));
                assert!(json);
            }
            other => panic!("expected File::Read, got {other:?}"),
        }

        let send_cli = Cli::try_parse_from([
            "wells",
            "file",
            "send",
            "/local/src.bin",
            "/remote/dst.bin",
            "--transport-cmd",
            "wells transport stdio",
            "--preview",
            "--expected-sha256",
            &"a".repeat(64),
            "--create-parents",
            "--json",
        ])
        .expect("parse file send");
        assert!(matches!(
            send_cli.command,
            Some(Commands::File {
                action: files::FileCommand::Send {
                    preview: true,
                    create_parents: true,
                    json: true,
                    ..
                }
            })
        ));

        let write_cli = Cli::try_parse_from([
            "wells",
            "file",
            "write",
            "/remote/doc.txt",
            "--content",
            "hello",
            "--create-only",
            "--json",
        ])
        .expect("parse file write");
        assert!(matches!(
            write_cli.command,
            Some(Commands::File {
                action: files::FileCommand::Write {
                    create_only: true,
                    json: true,
                    ..
                }
            })
        ));

        let replace_cli = Cli::try_parse_from([
            "wells",
            "file",
            "replace",
            "/remote/doc.txt",
            "--old",
            "foo",
            "--new",
            "bar",
            "--all",
            "--preview",
            "--json",
        ])
        .expect("parse file replace");
        assert!(matches!(
            replace_cli.command,
            Some(Commands::File {
                action: files::FileCommand::Replace {
                    all: true,
                    preview: true,
                    json: true,
                    ..
                }
            })
        ));

        let stage_cli = Cli::try_parse_from([
            "wells",
            "file",
            "stage-attachment",
            "/local/shot.png",
            "--machine",
            "box",
            "--session",
            "agent-1",
            "--paste",
            "--max-bytes",
            "4096",
            "--json",
        ])
        .expect("parse file stage-attachment");
        assert!(matches!(
            stage_cli.command,
            Some(Commands::File {
                action: files::FileCommand::StageAttachment {
                    paste: true,
                    max_bytes: 4096,
                    json: true,
                    ..
                }
            })
        ));

        // Conflicting flags must be rejected by clap.
        assert!(
            Cli::try_parse_from([
                "wells",
                "file",
                "read",
                "/tmp/a.txt",
                "--machine",
                "box",
                "--transport-cmd",
                "wells transport stdio",
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "wells",
                "file",
                "write",
                "/tmp/a.txt",
                "--content",
                "hi",
                "--from-file",
                "/tmp/b.txt",
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "wells",
                "file",
                "write",
                "/tmp/a.txt",
                "--content",
                "hi",
                "--create-only",
                "--expected-sha256",
                &"a".repeat(64),
            ])
            .is_err()
        );
    }
}

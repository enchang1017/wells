use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::Subcommand;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, sleep_until};
use wells_core::{
    AgentRegistry, DaemonClient, EventSubscription, FirstMessageMode, FirstMessageOutcome,
    FirstMessageStatus, RuntimePaths, default_personal_templates_dir, discover_templates,
    load_template, matches_ready_pattern, parse_label_kv, project_templates_dir,
    render_template_preview_with_registry,
};
use wells_protocol::{
    AgentState, DaemonEvent, EventsNotification, EventsSubscribeParams, ProcessState, SessionId,
    SessionInfo, SessionLabelParams, SessionReadParams, SessionSendParams, SessionSpawnParams,
};

use crate::{EXIT_CODE_TIMEOUT, emit_new_output, exit_code_from_process, run_client_command};

const READY_PATTERN_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Subcommand)]
pub enum TemplateCommand {
    /// List discovered project and personal single-task templates.
    Ls {
        /// Project directory used to discover `<cwd>/.wells/templates` (defaults to current directory).
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Preview a template's resolved command, labels, delivery mode, and composed first message without spawning.
    Show {
        /// Template name (project templates override personal templates of the same name).
        name: String,

        /// Optional runtime task to compose with the template body for preview.
        #[arg(long, value_name = "TEXT")]
        task: Option<String>,

        /// Project directory used to resolve `<cwd>/.wells/templates` (defaults to current directory).
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Spawn a managed session from a personal or project template with deterministic first-message delivery.
    Run {
        /// Template name (project templates override personal templates of the same name).
        name: String,

        /// Optional runtime task composed with the template prompt body.
        task: Option<String>,

        /// Run the session in the background and return once spawn + first-message delivery completes.
        #[arg(long)]
        bg: bool,

        /// Optional human-readable unique name for the spawned session.
        #[arg(long = "name", value_name = "SESSION_NAME")]
        session_name: Option<String>,

        /// Project / working directory override (also used to resolve `<cwd>/.wells/templates`).
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Attach or override `KEY=VALUE` session labels (repeatable).
        #[arg(long = "label", short = 'l', value_name = "K=V")]
        labels: Vec<String>,

        /// Override the template's first-message delivery mode (`arg` or `stdin`).
        #[arg(long, value_name = "MODE")]
        mode: Option<FirstMessageMode>,

        /// Override the readiness wait timeout in milliseconds for `stdin` mode.
        #[arg(long, value_name = "MS")]
        ready_timeout_ms: Option<u64>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

pub fn run_template_command(
    socket_override: Option<PathBuf>,
    autostart: bool,
    action: TemplateCommand,
) -> ExitCode {
    match action {
        TemplateCommand::Ls { cwd, json } => handle_template_ls(cwd, json),
        TemplateCommand::Show {
            name,
            task,
            cwd,
            json,
        } => handle_template_show(name, task, cwd, json),
        TemplateCommand::Run {
            name,
            task,
            bg,
            session_name,
            cwd,
            labels,
            mode,
            ready_timeout_ms,
            json,
        } => {
            if ready_timeout_ms == Some(0) {
                eprintln!("error: --ready-timeout-ms must be greater than 0");
                return ExitCode::FAILURE;
            }
            let opts = TemplateRunOptions {
                name,
                task,
                bg,
                session_name,
                cwd,
                label_args: labels,
                mode_override: mode,
                ready_timeout_override: ready_timeout_ms,
                as_json: json,
            };
            run_client_command(socket_override, autostart, move |paths| async move {
                handle_template_run(paths, opts).await
            })
        }
    }
}

fn resolve_discovery_cwd(cwd: Option<PathBuf>) -> Result<PathBuf, String> {
    match cwd {
        Some(dir) if dir.is_absolute() => Ok(dir),
        Some(dir) => std::env::current_dir()
            .map(|base| base.join(dir))
            .map_err(|err| format!("failed to resolve current directory: {err}")),
        None => std::env::current_dir()
            .map_err(|err| format!("failed to read current directory: {err}")),
    }
}

fn handle_template_ls(cwd: Option<PathBuf>, as_json: bool) -> ExitCode {
    let resolved_cwd = match resolve_discovery_cwd(cwd) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let personal_dir = default_personal_templates_dir();
    let project_dir = project_templates_dir(&resolved_cwd);
    let templates = discover_templates(&resolved_cwd, personal_dir.as_deref());

    if as_json {
        let doc = json!({
            "cwd": resolved_cwd.to_string_lossy(),
            "project_dir": project_dir.to_string_lossy(),
            "personal_dir": personal_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "templates": templates,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("template ls JSON serialization")
        );
        return ExitCode::SUCCESS;
    }

    if templates.is_empty() {
        println!("No templates found.");
        return ExitCode::SUCCESS;
    }

    println!(
        "{:<24} {:<16} {:<10} {:<8} DESCRIPTION",
        "NAME", "SCOPE", "AGENT", "MODE"
    );
    for tpl in templates {
        let scope_display = if tpl.shadows_personal {
            format!("{} (overrides)", tpl.scope)
        } else {
            tpl.scope.to_string()
        };
        let agent_display = tpl.agent.as_ref().map(|a| a.as_str()).unwrap_or("-");
        let desc = tpl.description.as_deref().unwrap_or("-");
        println!(
            "{:<24} {:<16} {:<10} {:<8} {}",
            tpl.name, scope_display, agent_display, tpl.first_message_mode, desc
        );
    }

    ExitCode::SUCCESS
}

fn handle_template_show(
    name: String,
    task: Option<String>,
    cwd: Option<PathBuf>,
    as_json: bool,
) -> ExitCode {
    let resolved_cwd = match resolve_discovery_cwd(cwd) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let personal_dir = default_personal_templates_dir();
    let template = match load_template(&name, &resolved_cwd, personal_dir.as_deref()) {
        Ok(tpl) => tpl,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let registry = AgentRegistry::load_default();
    let preview =
        render_template_preview_with_registry(&template, task.as_deref(), &registry, None, None);

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&preview).expect("template preview JSON serialization")
        );
        return ExitCode::SUCCESS;
    }

    println!("Template:    {} ({})", preview.name, preview.scope);
    println!("Source:      {}", preview.source_path.display());
    if let Some(ref desc) = preview.description {
        println!("Description: {desc}");
    }
    println!("Agent:       {}", preview.agent_kind);
    println!("Mode:        {}", preview.first_message_mode);
    if preview.first_message_mode == FirstMessageMode::Stdin {
        println!("Ready wait:  {}ms", preview.ready_timeout_ms);
        if let Some(ref pat) = preview.ready_pattern {
            println!("Pattern:     {pat}");
        }
    }
    if let Some(ref dir) = preview.cwd {
        println!("CWD:         {dir}");
    }
    println!("Command:     {}", format_argv(&preview.command));
    if !preview.labels.is_empty() {
        let pairs: Vec<String> = preview
            .labels
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        println!("Labels:      {}", pairs.join(", "));
    }
    match &preview.composed_message {
        Some(msg) => {
            println!("First message:\n{msg}");
        }
        None => {
            println!("First message: (none)");
        }
    }

    ExitCode::SUCCESS
}

struct TemplateRunOptions {
    name: String,
    task: Option<String>,
    bg: bool,
    session_name: Option<String>,
    cwd: Option<PathBuf>,
    label_args: Vec<String>,
    mode_override: Option<FirstMessageMode>,
    ready_timeout_override: Option<u64>,
    as_json: bool,
}

async fn handle_template_run(paths: RuntimePaths, opts: TemplateRunOptions) -> ExitCode {
    let explicit_cwd = opts.cwd.is_some();
    let discovery_cwd = match resolve_discovery_cwd(opts.cwd) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let personal_dir = default_personal_templates_dir();
    let template = match load_template(&opts.name, &discovery_cwd, personal_dir.as_deref()) {
        Ok(tpl) => tpl,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut cli_labels = BTreeMap::new();
    for raw in &opts.label_args {
        match parse_label_kv(raw) {
            Ok((k, v)) => {
                cli_labels.insert(k, v);
            }
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let registry = AgentRegistry::load_default();
    let preview = render_template_preview_with_registry(
        &template,
        opts.task.as_deref(),
        &registry,
        opts.mode_override,
        opts.ready_timeout_override,
    );

    let mut labels = preview.labels.clone();
    for (k, v) in cli_labels {
        labels.insert(k, v);
    }

    let spawn_cwd = if explicit_cwd {
        discovery_cwd.to_string_lossy().into_owned()
    } else if let Some(ref tpl_cwd) = preview.cwd {
        let p = Path::new(tpl_cwd);
        if p.is_absolute() {
            tpl_cwd.clone()
        } else {
            discovery_cwd.join(p).to_string_lossy().into_owned()
        }
    } else {
        discovery_cwd.to_string_lossy().into_owned()
    };

    let needs_stdin_delivery =
        preview.first_message_mode == FirstMessageMode::Stdin && preview.composed_message.is_some();

    let immediate_outcome = if preview.composed_message.is_none() {
        Some(FirstMessageOutcome::not_requested(
            preview.first_message_mode,
        ))
    } else if preview.first_message_mode == FirstMessageMode::Arg {
        Some(FirstMessageOutcome::passed_as_arg())
    } else {
        None
    };

    match immediate_outcome {
        Some(ref outcome) => labels.extend(outcome.to_labels()),
        None => labels.extend(FirstMessageOutcome::pending().to_labels()),
    }

    // Subscribe to daemon events BEFORE spawning when `stdin` delivery is needed so even
    // sub-millisecond OSC 7501 ready events or early exits cannot race past us.
    let pre_spawn_events = if needs_stdin_delivery {
        let sub_client = match DaemonClient::connect(&paths.socket_path).await {
            Ok(c) => c,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        };
        match sub_client
            .events_subscribe(&EventsSubscribeParams { target: None })
            .await
        {
            Ok(sub) => Some(sub),
            Err(err) => {
                eprintln!("error: failed to subscribe to daemon events: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let parent_session_id = std::env::var("WELLS_SESSION_ID")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(SessionId::new);

    let task_summary = opts
        .task
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| template.description.clone());

    let spawn_params = SessionSpawnParams {
        name: opts.session_name,
        command: preview.command.clone(),
        cwd: Some(spawn_cwd),
        env: BTreeMap::new(),
        cols: None,
        rows: None,
        agent_kind: Some(preview.agent_kind.clone()),
        team_id: None,
        team_name: None,
        role: None,
        parent_session_id,
        agent_session_hash: None,
        task_summary,
        worktree_path: None,
        labels,
    };

    let spawned = match client.session_spawn(&spawn_params).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut session = spawned.session;
    let outcome = if let Some(immediate) = immediate_outcome {
        immediate
    } else {
        let message = preview
            .composed_message
            .as_deref()
            .expect("composed message present for stdin delivery");
        let events_sub = pre_spawn_events.expect("event subscription established before spawn");
        let delivered = deliver_first_message_stdin(
            &mut client,
            events_sub,
            &session.id,
            message,
            preview.ready_timeout_ms,
            preview.ready_pattern.as_deref(),
        )
        .await;

        // Persist delivery outcome onto session labels so it remains inspectable via
        // `wells ls --label`, `wells logs`, and `session.get`.
        let outcome_labels = delivered.to_labels();
        if let Ok(updated) = client
            .session_label(&SessionLabelParams {
                target: session.id.as_str().to_owned(),
                set: outcome_labels.clone(),
                remove: Vec::new(),
            })
            .await
        {
            session.labels = updated.labels;
        } else {
            session.labels.extend(outcome_labels);
        }

        if let Ok(latest) = client.session_get(session.id.as_str()).await {
            session = latest.session;
        }

        delivered
    };

    if outcome.is_failure() {
        if opts.as_json {
            print_run_json(&template.name, template.scope.as_str(), &session, &outcome);
        } else {
            let reason = outcome.detail.as_deref().unwrap_or("delivery failed");
            eprintln!(
                "error: session {} spawned from template {:?}, but first message was not delivered ({}): {}",
                session.id, template.name, outcome.status, reason
            );
        }
        return if outcome.status == FirstMessageStatus::TimedOut {
            ExitCode::from(EXIT_CODE_TIMEOUT)
        } else {
            ExitCode::FAILURE
        };
    }

    if opts.bg {
        if opts.as_json {
            print_run_json(&template.name, template.scope.as_str(), &session, &outcome);
        } else {
            match &session.name {
                Some(name) => println!(
                    "{} ({}) [template={}, first_message={}]",
                    session.id, name, template.name, outcome.status
                ),
                None => println!(
                    "{} [template={}, first_message={}]",
                    session.id, template.name, outcome.status
                ),
            }
        }
        return ExitCode::SUCCESS;
    }

    // Foreground mode: stream output until child exits and propagate exit code.
    let session_id = session.id.as_str().to_owned();
    let mut emitted_bytes = 0usize;
    loop {
        if !opts.as_json {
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
            if !opts.as_json {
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
                print_run_json(
                    &template.name,
                    template.scope.as_str(),
                    &current.session,
                    &outcome,
                );
            }
            return exit_code_from_process(&current.session.process);
        }

        sleep(Duration::from_millis(20)).await;
    }
}

/// Waits for `session_id` to reach a ready state (OSC 7501 `idle`/`working`/`blocked` or
/// `ready_pattern` match on VT100 output) within `timeout_ms`, then sends `message` ONCE.
///
/// Guarantees:
/// - Never double-sends or retries on timeout, early exit, or send failure.
/// - Returns an explicit, inspectable [`FirstMessageOutcome`].
pub(crate) async fn deliver_first_message_stdin(
    client: &mut DaemonClient,
    mut events_sub: EventSubscription,
    session_id: &SessionId,
    message: &str,
    timeout_ms: u64,
    ready_pattern: Option<&str>,
) -> FirstMessageOutcome {
    // Forward event frames through a cancel-safe mpsc channel so `tokio::select!` cannot cancel
    // an in-progress `BufReader::read_line` on the Unix socket.
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<EventsNotification>();
    let reader_task = tokio::spawn(async move {
        while let Ok(Some(notif)) = events_sub.next_event().await {
            if ev_tx.send(notif).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut events_open = true;

    let ready_reason: Result<String, FirstMessageOutcome> = loop {
        // Check VT100 ready_pattern immediately if configured.
        if let Some(pattern) = ready_pattern
            && let Ok(read) = client
                .session_read(&SessionReadParams {
                    target: session_id.as_str().to_owned(),
                    lines: None,
                    raw: false,
                })
                .await
            && matches_ready_pattern(&read.content, pattern)
        {
            break Ok(format!("matched ready_pattern {pattern:?}"));
        }

        if Instant::now() >= deadline {
            if let Ok(info) = client.session_get(session_id.as_str()).await
                && info.session.process.is_exited()
            {
                break Err(FirstMessageOutcome::session_exited_before_ready(
                    format_exit_detail(&info.session.process),
                ));
            }
            break Err(FirstMessageOutcome::timed_out(timeout_ms, ready_pattern));
        }

        let poll_wait = if ready_pattern.is_some() || !events_open {
            let next_tick = Instant::now() + READY_PATTERN_POLL_INTERVAL;
            next_tick.min(deadline)
        } else {
            deadline
        };

        tokio::select! {
            maybe_notif = ev_rx.recv(), if events_open => {
                match maybe_notif {
                    Some(notif) => {
                        if notif.event.session_id() != session_id {
                            continue;
                        }
                        match notif.event {
                            DaemonEvent::SessionExited { exit_code, signal, .. } => {
                                let detail = format_exit_parts(exit_code, signal.as_deref());
                                break Err(FirstMessageOutcome::session_exited_before_ready(detail));
                            }
                            DaemonEvent::SessionStatusChanged { current, .. }
                                if matches!(
                                    current.state,
                                    AgentState::Idle | AgentState::Working | AgentState::Blocked
                                ) =>
                            {
                                break Ok(format!("osc7501 status: {}", current.state));
                            }
                            _ => {}
                        }
                    }
                    None => {
                        events_open = false;
                    }
                }
            }
            () = sleep_until(poll_wait) => {
                if let Ok(info) = client.session_get(session_id.as_str()).await
                    && info.session.process.is_exited()
                {
                    break Err(FirstMessageOutcome::session_exited_before_ready(
                        format_exit_detail(&info.session.process),
                    ));
                }
            }
        }
    };

    reader_task.abort();

    let reason = match ready_reason {
        Ok(reason) => reason,
        Err(failure_outcome) => return failure_outcome,
    };

    let text = match crate::messaging::caller_session_id() {
        Some(caller) => {
            let envelope = crate::messaging::caller_envelope(client, &caller).await;
            wells_core::message::render_envelope(&envelope, message)
        }
        None => message.to_owned(),
    };
    match client
        .session_send(&SessionSendParams {
            target: session_id.as_str().to_owned(),
            text: Some(text),
            keys: Vec::new(),
            no_enter: false,
        })
        .await
    {
        Ok(_) => FirstMessageOutcome::sent_after_ready(Some(reason)),
        Err(err) => FirstMessageOutcome::send_failed(err.to_string()),
    }
}

fn format_exit_detail(process: &ProcessState) -> String {
    match process {
        ProcessState::Exited {
            exit_code, signal, ..
        } => format_exit_parts(*exit_code, signal.as_deref()),
        _ => "session exited before becoming ready".to_owned(),
    }
}

fn format_exit_parts(exit_code: Option<i32>, signal: Option<&str>) -> String {
    match (exit_code, signal) {
        (Some(code), _) => {
            format!("session exited with code {code} before becoming ready; first message not sent")
        }
        (None, Some(sig)) => {
            format!("session terminated by {sig} before becoming ready; first message not sent")
        }
        (None, None) => "session exited before becoming ready; first message not sent".to_owned(),
    }
}

fn print_run_json(
    template_name: &str,
    scope: &str,
    session: &SessionInfo,
    outcome: &FirstMessageOutcome,
) {
    let doc = json!({
        "template": {
            "name": template_name,
            "scope": scope,
        },
        "session": session,
        "first_message": outcome,
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&doc).expect("template run JSON serialization")
    );
}

fn format_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if arg.is_empty()
                || arg
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
            {
                format!("{arg:?}")
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

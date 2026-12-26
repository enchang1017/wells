pub mod auth;
mod bridge;
mod client;
mod feed;
mod output;
mod result;
mod send;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Subcommand};
use wells_core::RuntimePaths;
use wells_protocol::collab::{
    CollabAuth, CollabCloseParams, CollabCloseResult, CollabDispatchParams, CollabListParams,
    CollabListResult, CollabReadParams, CollabReadResult, CollabRegisterParams,
    CollabRegisterResult, CollabSendParams, CollabTaskGetParams, CollabTaskListParams,
    CollabTaskListResult, EventCursor, MessageInfo, MessageState, TaskInfo, collab_method, limits,
};

use bridge::{Sink, parse_sink, run_bridge};
use client::{CallError, absolute, call, run_with_daemon};
use feed::{acknowledge, fetch, parse_cursor};
use output::{
    collaborator_line, event_line, message_line, task_details, task_line, write_json, write_line,
};

pub use result::{ResultCommand, run_result};
pub use send::{CollaboratorMessage, send_to_collaborator};

#[derive(Debug, Subcommand)]
pub enum CollabCommand {
    /// Register an agent outside Wells as a collaborator and create its token file.
    Register(RegisterArgs),
    /// List registered collaborators.
    Ls {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Start a coding agent on a task owned by the collaborator.
    Dispatch(DispatchArgs),
    /// Send a message to a worker of an owned task.
    Send(SendArgs),
    /// Read the screen of an owned worker.
    Read {
        #[command(flatten)]
        identity: Identity,
        /// Task id, or the name, address or id of an owned session.
        task: String,
        /// Number of lines to read from the end.
        #[arg(long, value_name = "N")]
        lines: Option<u32>,
    },
    /// Show one task with its last result and message states.
    Task {
        #[command(flatten)]
        identity: Identity,
        /// Task id, or the name, address or id of an owned session.
        task: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the collaborator's tasks.
    Tasks {
        #[command(flatten)]
        identity: Identity,
        /// Include closed tasks.
        #[arg(long)]
        all: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Fetch or follow the collaborator's events.
    Events(EventsArgs),
    /// Acknowledge every event up to SEQ.
    Ack {
        #[command(flatten)]
        identity: Identity,
        /// Highest processed sequence number.
        seq: u64,
    },
    /// End an owned task and its session.
    Close {
        #[command(flatten)]
        identity: Identity,
        /// Task id, or the name, address or id of an owned session.
        task: String,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Forward events to a sink in the foreground, acknowledging what was written.
    Bridge {
        #[command(flatten)]
        identity: Identity,
        /// `stdout` (one JSON event per line) or `file:<dir>` (existing directory).
        #[arg(long, value_parser = parse_sink)]
        sink: Sink,
        /// Start after this sequence number, or at the acknowledged cursor.
        #[arg(long, value_name = "SEQ|acked", default_value = "acked", value_parser = parse_cursor)]
        since: EventCursor,
    },
}

#[derive(Debug, Args)]
pub struct Identity {
    /// Collaborator to act as.
    #[arg(long = "as", value_name = "ID")]
    as_id: String,
}

#[derive(Debug, Args)]
pub struct RegisterArgs {
    /// Collaborator id: lowercase letters, digits and '-'.
    id: String,
    /// Directory the collaborator may start tasks in (repeatable).
    #[arg(long = "root", value_name = "DIR", required = true)]
    roots: Vec<PathBuf>,
    /// Human-readable name.
    #[arg(long, value_name = "NAME")]
    display: Option<String>,
    /// Allow one running Wells session to act as this collaborator.
    #[arg(long, value_name = "SESSION")]
    bind_session: Option<String>,
    /// Replace an existing registration and rotate its token.
    #[arg(long)]
    replace: bool,
    /// Output machine-readable JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct DispatchArgs {
    #[command(flatten)]
    identity: Identity,
    /// Unique session name for the worker.
    #[arg(long)]
    name: String,
    /// Working directory inside a registered root.
    #[arg(long, value_name = "DIR")]
    cwd: PathBuf,
    /// Registered agent kind, for example `claude` or `codex`.
    #[arg(long, value_name = "KIND")]
    agent: String,
    /// First message for the worker.
    #[arg(long, value_name = "TEXT")]
    message: Option<String>,
    /// Deduplication id: repeating it returns the original task.
    #[arg(long, value_name = "ID")]
    client_task_id: Option<String>,
    /// Output machine-readable JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct SendArgs {
    #[command(flatten)]
    identity: Identity,
    /// Task id, or the name, address or id of an owned session.
    task: String,
    /// Message text.
    text: String,
    /// Deduplication id: repeating it does not send again.
    #[arg(long, value_name = "ID")]
    client_msg_id: Option<String>,
    /// Output machine-readable JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct EventsArgs {
    #[command(flatten)]
    identity: Identity,
    /// Return events after this sequence number, or after the acknowledged cursor.
    #[arg(long, value_name = "SEQ|acked", default_value = "acked", value_parser = parse_cursor)]
    since: EventCursor,
    /// Maximum number of events per fetch.
    #[arg(long, value_name = "N")]
    limit: Option<u32>,
    /// Wait up to this long when nothing is new.
    #[arg(long, value_name = "MS", conflicts_with = "follow")]
    wait_ms: Option<u64>,
    /// Keep printing new events until interrupted.
    #[arg(long)]
    follow: bool,
    /// Output machine-readable JSON (one event per line with --follow).
    #[arg(long)]
    json: bool,
}

type Outcome = Result<ExitCode, String>;

pub fn run(socket: Option<PathBuf>, autostart: bool, action: CollabCommand) -> ExitCode {
    run_with_daemon(socket, autostart, "collab", move |paths| async move {
        match action {
            CollabCommand::Register(args) => register(&paths, args).await,
            CollabCommand::Ls { json } => list(&paths, json).await,
            CollabCommand::Dispatch(args) => dispatch(&paths, args).await,
            CollabCommand::Send(args) => send_message(&paths, args).await,
            CollabCommand::Read {
                identity,
                task,
                lines,
            } => read(&paths, &identity, task, lines).await,
            CollabCommand::Task {
                identity,
                task,
                json,
            } => show_task(&paths, &identity, task, json).await,
            CollabCommand::Tasks {
                identity,
                all,
                json,
            } => list_tasks(&paths, &identity, all, json).await,
            CollabCommand::Events(args) => events(&paths, args).await,
            CollabCommand::Ack { identity, seq } => ack(&paths, &identity, seq).await,
            CollabCommand::Close {
                identity,
                task,
                json,
            } => close(&paths, &identity, task, json).await,
            CollabCommand::Bridge {
                identity,
                sink,
                since,
            } => {
                let auth = identity.load()?;
                run_bridge(&paths, &auth, &sink, since).await?;
                Ok(ExitCode::SUCCESS)
            }
        }
    })
}

impl Identity {
    fn load(&self) -> Result<CollabAuth, String> {
        auth::load_auth(&self.as_id)
    }
}

async fn register(paths: &RuntimePaths, args: RegisterArgs) -> Outcome {
    let roots = args
        .roots
        .iter()
        .map(|root| absolute(root))
        .collect::<Result<Vec<_>, _>>()?;
    let params = CollabRegisterParams {
        id: args.id,
        roots,
        display: args.display,
        bind_session: args.bind_session,
        replace: args.replace,
    };
    let result: CollabRegisterResult = call(paths, collab_method::REGISTER, &params).await?;
    if args.json {
        write_json(&result)?;
    } else {
        write_line(&collaborator_line(&result.collaborator))?;
        write_line(&format!("token file: {}", result.token_path))?;
    }
    Ok(ExitCode::SUCCESS)
}

async fn list(paths: &RuntimePaths, json: bool) -> Outcome {
    let result: CollabListResult = call(paths, collab_method::LIST, &CollabListParams {}).await?;
    if json {
        write_json(&result)?;
    } else {
        for info in &result.collaborators {
            write_line(&collaborator_line(info))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn dispatch(paths: &RuntimePaths, args: DispatchArgs) -> Outcome {
    let CollabAuth { as_id, token } = args.identity.load()?;
    let params = CollabDispatchParams {
        as_id,
        token,
        name: args.name,
        cwd: absolute(&args.cwd)?,
        agent: args.agent,
        message: args.message,
        client_task_id: args.client_task_id,
    };
    let task: TaskInfo = call(paths, collab_method::DISPATCH, &params).await?;
    print_task(&task, args.json)
}

fn print_task(task: &TaskInfo, json: bool) -> Outcome {
    if json {
        write_json(task)?;
    } else {
        for line in task_details(task) {
            write_line(&line)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn send_message(paths: &RuntimePaths, args: SendArgs) -> Outcome {
    let CollabAuth { as_id, token } = args.identity.load()?;
    let params = CollabSendParams {
        as_id,
        token,
        task: args.task,
        text: args.text,
        client_msg_id: args.client_msg_id,
    };
    let message: MessageInfo = call(paths, collab_method::SEND, &params).await?;
    if args.json {
        write_json(&message)?;
    } else {
        write_line(&message_line(&message))?;
    }
    Ok(send_exit_code(message.state))
}

fn send_exit_code(state: MessageState) -> ExitCode {
    match state {
        MessageState::BlockedRefused | MessageState::TimedOut | MessageState::Cancelled => {
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

async fn read(
    paths: &RuntimePaths,
    identity: &Identity,
    task: String,
    lines: Option<u32>,
) -> Outcome {
    let CollabAuth { as_id, token } = identity.load()?;
    let params = CollabReadParams {
        as_id,
        token,
        task,
        lines,
    };
    let result: CollabReadResult = call(paths, collab_method::READ, &params).await?;
    write_line(result.content.trim_end())?;
    Ok(ExitCode::SUCCESS)
}

async fn show_task(paths: &RuntimePaths, identity: &Identity, task: String, json: bool) -> Outcome {
    let CollabAuth { as_id, token } = identity.load()?;
    let params = CollabTaskGetParams { as_id, token, task };
    let task: TaskInfo = call(paths, collab_method::TASK_GET, &params).await?;
    print_task(&task, json)
}

async fn list_tasks(paths: &RuntimePaths, identity: &Identity, all: bool, json: bool) -> Outcome {
    let CollabAuth { as_id, token } = identity.load()?;
    let params = CollabTaskListParams {
        as_id,
        token,
        include_closed: all,
    };
    let result: CollabTaskListResult = call(paths, collab_method::TASK_LIST, &params).await?;
    if json {
        write_json(&result)?;
    } else {
        for task in &result.tasks {
            write_line(&task_line(task))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn events(paths: &RuntimePaths, args: EventsArgs) -> Outcome {
    let auth = args.identity.load()?;
    let wait_ms = if args.follow {
        Some(limits::EVENTS_WAIT_MS_MAX)
    } else {
        args.wait_ms
    };
    let mut since = args.since;
    loop {
        let batch = fetch(&paths.socket_path, &auth, since, args.limit, wait_ms)
            .await
            .map_err(CallError::into_message)?;
        if args.json && !args.follow {
            write_json(&batch)?;
            return Ok(ExitCode::SUCCESS);
        }
        for event in &batch.events {
            if args.json {
                write_json(event)?;
            } else {
                write_line(&event_line(event))?;
            }
        }
        if !args.follow {
            return Ok(ExitCode::SUCCESS);
        }
        since = EventCursor::Seq(batch.next_since);
    }
}

async fn ack(paths: &RuntimePaths, identity: &Identity, seq: u64) -> Outcome {
    let auth = identity.load()?;
    let result = acknowledge(&paths.socket_path, &auth, seq)
        .await
        .map_err(CallError::into_message)?;
    write_line(&result.acked_seq.to_string())?;
    Ok(ExitCode::SUCCESS)
}

async fn close(paths: &RuntimePaths, identity: &Identity, task: String, json: bool) -> Outcome {
    let CollabAuth { as_id, token } = identity.load()?;
    let params = CollabCloseParams { as_id, token, task };
    let result: CollabCloseResult = call(paths, collab_method::CLOSE, &params).await?;
    if json {
        write_json(&result)?;
    } else {
        write_line(&format!(
            "{}  killed={} removed={}",
            result.task_id, result.killed, result.removed
        ))?;
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests;

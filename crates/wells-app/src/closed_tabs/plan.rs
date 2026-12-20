use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use wells_core::AgentRegistry;
use wells_protocol::{AgentKind, SessionId, SessionInfo, SessionSpawnParams};

use super::ClosedSession;
use crate::launch::find_executable;
use crate::layout::{PaneId, SplitNode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnavailableReason {
    DaemonOffline,
    MachineOffline(String),
    RemoteEnded(String),
    PlainShell,
    NoResumeId,
    MissingCli(String),
    CwdMissing(String),
    ResumeFailed(String),
}

impl UnavailableReason {
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::DaemonOffline => {
                "The Wells daemon is offline, so Wells cannot tell whether this work is still running."
                    .to_owned()
            }
            Self::MachineOffline(machine) => {
                format!("{machine} is offline. Its sessions keep running there; reopen when it reconnects.")
            }
            Self::RemoteEnded(machine) => {
                format!("This session ended on {machine}. Wells does not resume remote sessions.")
            }
            Self::PlainShell => "This shell ended. Shells cannot be resumed.".to_owned(),
            Self::NoResumeId => {
                "This session ended and Wells has no resume id for it.".to_owned()
            }
            Self::MissingCli(binary) => format!("{binary} is not on the login PATH."),
            Self::CwdMissing(cwd) => format!("The folder {cwd} no longer exists."),
            Self::ResumeFailed(message) => message.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    pub session: ClosedSession,
    pub reason: UnavailableReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneRestore {
    Empty,
    Reattach {
        session_id: String,
    },
    Resume {
        params: Box<SessionSpawnParams>,
        replaces: String,
    },
    Unavailable(Box<Unavailable>),
}

pub struct RestoreContext<'a> {
    pub machine: Option<&'a str>,
    pub online: bool,
    pub live: &'a [SessionInfo],
    pub search_path: &'a str,
    pub registry: &'a AgentRegistry,
}

fn unavailable(session: &ClosedSession, reason: UnavailableReason) -> PaneRestore {
    PaneRestore::Unavailable(Box::new(Unavailable {
        session: session.clone(),
        reason,
    }))
}

fn same_kind(a: Option<&AgentKind>, b: Option<&AgentKind>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

#[must_use]
pub fn running_copy(
    session_id: &str,
    hash: Option<&str>,
    kind: Option<&AgentKind>,
    live: &[SessionInfo],
) -> Option<String> {
    let running = || live.iter().filter(|s| !s.process.is_exited());
    if let Some(same) = running().find(|s| s.id.as_str() == session_id) {
        return Some(same.id.as_str().to_owned());
    }
    let hash = hash.map(str::trim).filter(|h| !h.is_empty())?;
    running()
        .find(|s| {
            s.meta.agent_session_hash.as_deref().map(str::trim) == Some(hash)
                && same_kind(s.meta.agent_kind.as_ref(), kind)
        })
        .map(|s| s.id.as_str().to_owned())
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[must_use]
pub fn resolve_binary(binary: &str, search_path: &str, fallback: Option<&str>) -> Option<PathBuf> {
    let path = Path::new(binary);
    if path.is_absolute() {
        return is_executable(path).then(|| path.to_path_buf());
    }
    if binary.contains('/') || binary.is_empty() {
        return None;
    }
    find_executable(search_path, binary).or_else(|| {
        let candidate = Path::new(fallback?);
        (candidate.is_absolute()
            && candidate.file_name() == Some(binary.as_ref())
            && is_executable(candidate))
        .then(|| candidate.to_path_buf())
    })
}

fn path_string(path: PathBuf) -> Option<String> {
    path.into_os_string().into_string().ok()
}

#[must_use]
pub fn plan_session(session: &ClosedSession, ctx: &RestoreContext<'_>) -> PaneRestore {
    if !ctx.online {
        return unavailable(
            session,
            ctx.machine.map_or(UnavailableReason::DaemonOffline, |m| {
                UnavailableReason::MachineOffline(m.to_owned())
            }),
        );
    }
    if let Some(session_id) = running_copy(
        &session.session_id,
        session.resume_hash(),
        session.agent_kind.as_ref(),
        ctx.live,
    ) {
        return PaneRestore::Reattach { session_id };
    }
    if let Some(machine) = ctx.machine {
        return unavailable(session, UnavailableReason::RemoteEnded(machine.to_owned()));
    }
    match resume_params(session, ctx) {
        Ok(params) => PaneRestore::Resume {
            params: Box::new(params),
            replaces: session.session_id.clone(),
        },
        Err(reason) => unavailable(session, reason),
    }
}

fn resolved_kind(session: &ClosedSession, registry: &AgentRegistry) -> AgentKind {
    session
        .agent_kind
        .clone()
        .unwrap_or_else(|| registry.detect_from_command(&session.command))
}

fn resume_params(
    session: &ClosedSession,
    ctx: &RestoreContext<'_>,
) -> Result<SessionSpawnParams, UnavailableReason> {
    let kind = resolved_kind(session, ctx.registry);
    if kind == AgentKind::Shell {
        return Err(UnavailableReason::PlainShell);
    }
    let hash = session.resume_hash().ok_or(UnavailableReason::NoResumeId)?;
    if ctx
        .registry
        .get(&kind)
        .is_none_or(|adapter| adapter.resume_args.is_empty())
    {
        return Err(UnavailableReason::NoResumeId);
    }
    let cwd = session.effective_cwd().to_owned();
    if !Path::new(&cwd).is_dir() {
        return Err(UnavailableReason::CwdMissing(cwd));
    }
    let mut command =
        ctx.registry
            .build_resume_command_for(Some(&kind), &session.command, Some(hash));
    let binary = command.first().cloned().unwrap_or_default();
    let resolved = resolve_binary(
        &binary,
        ctx.search_path,
        session.command.first().map(String::as_str),
    )
    .and_then(path_string)
    .ok_or_else(|| UnavailableReason::MissingCli(binary.clone()))?;
    command[0] = resolved;
    Ok(spawn_params(session, kind, command, cwd, ctx.search_path))
}

fn spawn_params(
    session: &ClosedSession,
    kind: AgentKind,
    command: Vec<String>,
    cwd: String,
    search_path: &str,
) -> SessionSpawnParams {
    let mut env = BTreeMap::new();
    if !search_path.is_empty() {
        env.insert("PATH".to_owned(), search_path.to_owned());
    }
    SessionSpawnParams {
        name: session.name.clone(),
        command,
        cwd: Some(cwd),
        env,
        cols: None,
        rows: None,
        agent_kind: Some(kind),
        team_id: session.team_id.clone(),
        team_name: session.team_name.clone(),
        role: (!session.role.is_solo()).then_some(session.role),
        parent_session_id: session.parent_session_id.clone().map(SessionId::new),
        agent_session_hash: session.agent_session_hash.clone(),
        task_summary: session.task_summary.clone(),
        worktree_path: session.worktree_path.clone(),
        labels: session.labels.clone(),
    }
}

#[must_use]
pub fn fresh_command(
    session: &ClosedSession,
    search_path: &str,
    registry: &AgentRegistry,
) -> Vec<String> {
    let kind = resolved_kind(session, registry);
    let original = session.command.first().map(String::as_str);
    let mut command = match registry.get(&kind) {
        Some(adapter) if kind != AgentKind::Shell => vec![adapter.cli_binary.clone()],
        _ => session.command.clone(),
    };
    let Some(binary) = command.first().cloned() else {
        return Vec::new();
    };
    match resolve_binary(&binary, search_path, original).and_then(path_string) {
        Some(resolved) => {
            command[0] = resolved;
            command
        }
        None => Vec::new(),
    }
}

#[must_use]
pub fn remap_tree(
    root: &SplitNode,
    alloc: &mut impl FnMut() -> PaneId,
) -> (SplitNode, Vec<(PaneId, PaneId)>) {
    let mut pairs = Vec::new();
    let node = remap_node(root, alloc, &mut pairs);
    (node, pairs)
}

fn remap_node(
    node: &SplitNode,
    alloc: &mut impl FnMut() -> PaneId,
    pairs: &mut Vec<(PaneId, PaneId)>,
) -> SplitNode {
    match node {
        SplitNode::Leaf { pane_id, .. } => {
            let fresh = alloc();
            pairs.push((*pane_id, fresh));
            SplitNode::Leaf {
                pane_id: fresh,
                session_id: None,
            }
        }
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => SplitNode::Split {
            axis: *axis,
            ratio: *ratio,
            first: Box::new(remap_node(first, alloc, pairs)),
            second: Box::new(remap_node(second, alloc, pairs)),
        },
    }
}

use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc as std_mpsc;

use wells_core::{CoreError, RuntimePaths, stop_daemon};
use wells_protocol::{
    SessionInfo, SessionListParams, SessionPreserveParams, SessionPreserveResult,
};

use super::{AppBackendConfig, BackendEvent, ConnectedSession};
use crate::daemon_restart::{
    DaemonRestartCommand, DaemonRestartEvent, FORCE_STOP_TIMEOUT, GRACEFUL_STOP_TIMEOUT,
    RestartCandidate, RestartReport, RestartRequest, RestartTarget, is_running, match_recovered,
    remap_pane_targets,
};
use crate::layout::PaneId;

#[derive(Debug)]
pub(super) struct PendingRestart {
    keep: Vec<RestartTarget>,
    skipped: Vec<RestartTarget>,
}

fn emit(event_tx: &std_mpsc::Sender<BackendEvent>, event: DaemonRestartEvent) {
    let _ = event_tx.send(BackendEvent::DaemonRestart(event));
}

pub(super) async fn dispatch(
    command: DaemonRestartCommand,
    conn: &mut ConnectedSession,
    event_tx: &std_mpsc::Sender<BackendEvent>,
) {
    let event = match command {
        DaemonRestartCommand::Prepare => {
            DaemonRestartEvent::Candidates(gather_candidates(conn).await)
        }
        DaemonRestartCommand::Run(_) => {
            DaemonRestartEvent::Failed("The daemon restart could not start; try again.".to_owned())
        }
    };
    emit(event_tx, event);
}

pub(super) fn offline(event_tx: &std_mpsc::Sender<BackendEvent>) {
    emit(
        event_tx,
        DaemonRestartEvent::Failed(
            "The wells daemon is disconnected; try again once it reconnects.".to_owned(),
        ),
    );
}

async fn gather_candidates(conn: &mut ConnectedSession) -> Result<Vec<RestartCandidate>, String> {
    let listed = conn
        .rpc_client
        .session_list(&SessionListParams {
            include_exited: false,
        })
        .await
        .map_err(|err| format!("Could not list running sessions: {err}"))?;
    let mut candidates = Vec::new();
    for session in listed.sessions.iter().filter(|s| is_running(s)) {
        let preserve = query_preserve(conn, session.id.as_str()).await.ok();
        candidates.push(RestartCandidate::from_session(session, preserve.as_ref()));
    }
    Ok(candidates)
}

async fn query_preserve(
    conn: &mut ConnectedSession,
    target: &str,
) -> Result<SessionPreserveResult, CoreError> {
    conn.rpc_client
        .session_preserve(&preserve_params(target, None))
        .await
}

async fn set_preserved(
    conn: &mut ConnectedSession,
    target: &str,
    on: bool,
) -> Result<(), CoreError> {
    conn.rpc_client
        .session_preserve(&preserve_params(target, Some(on)))
        .await
        .map(|_| ())
}

fn preserve_params(target: &str, preserved: Option<bool>) -> SessionPreserveParams {
    SessionPreserveParams {
        target: target.to_owned(),
        preserved,
        resume_cmd: None,
        clear_resume_cmd: false,
    }
}

pub(super) async fn run(
    config: &AppBackendConfig,
    conn: &mut ConnectedSession,
    request: RestartRequest,
    event_tx: &std_mpsc::Sender<BackendEvent>,
) -> Option<PendingRestart> {
    if config.remote.is_some() {
        emit(
            event_tx,
            DaemonRestartEvent::Failed("Only the local daemon can be restarted here.".to_owned()),
        );
        return None;
    }
    let paths = &config.paths;
    if let Err(message) = apply_preservation(conn, &request).await {
        emit(event_tx, DaemonRestartEvent::Failed(message));
        return None;
    }
    emit(
        event_tx,
        DaemonRestartEvent::Progress("Stopping the daemon…".to_owned()),
    );
    if let Err(message) = stop_gracefully_then_force(paths, event_tx).await {
        emit(event_tx, DaemonRestartEvent::Failed(message));
        return None;
    }
    emit(
        event_tx,
        DaemonRestartEvent::Progress("Starting the bundled daemon…".to_owned()),
    );
    Some(PendingRestart {
        keep: request.keep,
        skipped: request.skipped,
    })
}

async fn apply_preservation(
    conn: &mut ConnectedSession,
    request: &RestartRequest,
) -> Result<(), String> {
    let steps = request
        .enable
        .iter()
        .map(|target| (target, true))
        .chain(request.disable.iter().map(|target| (target, false)));
    let mut done: Vec<(&RestartTarget, bool)> = Vec::new();
    for (target, on) in steps {
        if let Err(err) = set_preserved(conn, &target.session_id, on).await {
            let verb = if on { "preserve" } else { "stop preserving" };
            let mut message = format!(
                "Could not {verb} {}: {err}. The daemon was not stopped.",
                target.label
            );
            let undo_failed = rollback(conn, &done).await;
            if !undo_failed.is_empty() {
                message.push_str(&format!(
                    " Preservation could not be undone for: {}.",
                    undo_failed.join(", ")
                ));
            }
            return Err(message);
        }
        done.push((target, on));
    }
    Ok(())
}

async fn rollback(conn: &mut ConnectedSession, done: &[(&RestartTarget, bool)]) -> Vec<String> {
    let mut failed = Vec::new();
    for (target, on) in done.iter().rev() {
        if set_preserved(conn, &target.session_id, !on).await.is_err() {
            failed.push(target.label.clone());
        }
    }
    failed
}

async fn stop_gracefully_then_force(
    paths: &RuntimePaths,
    event_tx: &std_mpsc::Sender<BackendEvent>,
) -> Result<(), String> {
    match stop_daemon(paths, false, GRACEFUL_STOP_TIMEOUT).await {
        Ok(_) => Ok(()),
        Err(CoreError::DaemonStopTimeout { .. }) => {
            emit(
                event_tx,
                DaemonRestartEvent::Progress(
                    "The daemon did not stop in time; forcing it…".to_owned(),
                ),
            );
            stop_daemon(paths, true, FORCE_STOP_TIMEOUT)
                .await
                .map(|_| ())
                .map_err(stop_failed)
        }
        Err(err) => Err(stop_failed(err)),
    }
}

fn stop_failed(err: CoreError) -> String {
    format!(
        "Could not stop the daemon: {err}. Run `{}` and reopen Wells.",
        crate::daemon_version::DAEMON_RESTART_COMMAND
    )
}

pub(super) fn autostart_failed(
    pending: &mut Option<PendingRestart>,
    event_tx: &std_mpsc::Sender<BackendEvent>,
    reason: &str,
) {
    if pending.take().is_some() {
        emit(
            event_tx,
            DaemonRestartEvent::Failed(format!(
                "The daemon stopped but the bundled daemon did not start: {reason}. Preserved \
                 sessions come back the next time a daemon starts."
            )),
        );
    }
}

pub(super) async fn finish(
    conn: &mut ConnectedSession,
    pending: PendingRestart,
    sessions: &[SessionInfo],
    version_warning: Option<String>,
    desired_panes: &mut HashMap<PaneId, String>,
    event_tx: &std_mpsc::Sender<BackendEvent>,
) {
    let lineage = recovered_lineage(conn, sessions).await;
    let (restored, lost) = match_recovered(&pending.keep, &lineage);
    let report = RestartReport {
        restored,
        lost,
        skipped: pending.skipped,
        version_warning,
    };
    let dropped: BTreeSet<String> = pending
        .keep
        .iter()
        .chain(report.skipped.iter())
        .map(|target| target.session_id.clone())
        .collect();
    *desired_panes = remap_pane_targets(desired_panes, &report.remap(), &dropped);
    emit(event_tx, DaemonRestartEvent::Finished(report));
}

async fn recovered_lineage(
    conn: &mut ConnectedSession,
    sessions: &[SessionInfo],
) -> Vec<(String, Option<String>)> {
    let mut lineage = Vec::new();
    for session in sessions.iter().filter(|s| is_running(s)) {
        let from = query_preserve(conn, session.id.as_str())
            .await
            .ok()
            .and_then(|res| res.recovered_from_session_id)
            .map(|id| id.as_str().to_owned());
        lineage.push((session.id.as_str().to_owned(), from));
    }
    lineage
}

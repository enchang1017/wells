use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wells_app::daemon_restart::{
    DaemonRestartCommand, DaemonRestartEvent, GRACEFUL_STOP_TIMEOUT, RestartCandidate,
    RestartReport, RestartRequest, RestartSelection, RestartTarget, remap_local_panes,
};
use wells_app::{
    AppBackend, AppBackendConfig, BackendCommand, BackendEvent, PaneId, WorkspaceLayout,
};
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    pid_path_for_socket, stop_daemon,
};
use wells_protocol::{
    SessionListParams, SessionPreserveParams, SessionPreserveResult, SessionSpawnParams,
};
use wells_test_harness::{TestSandbox, wait_until};

const CHILD_ENV: &str = "WELLS_F88_CHILD_DAEMON";
const CHILD_TEST: &str = "f88_child_daemon";

#[test]
#[ignore = "entry point for the sandbox daemon started by the restart test"]
fn f88_child_daemon() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let paths = RuntimePaths::resolve(None).expect("child runtime paths");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("child runtime");
    runtime.block_on(async move {
        let notifier: Arc<dyn Notifier> = Arc::new(MockNotifier::new());
        let config = NotificationConfig {
            enabled: false,
            ..NotificationConfig::default()
        };
        let server = DaemonServer::bind_with_notifier(paths, config, notifier)
            .await
            .expect("bind child daemon");
        server.run().await.expect("child daemon run");
    });
}

fn write_daemon_wrapper(sandbox: &TestSandbox) -> PathBuf {
    let exe = std::env::current_exe().expect("test executable");
    let wrapper = sandbox.bin_dir().join("wells");
    let script = format!(
        "#!/bin/sh\nexec \"{}\" --exact {CHILD_TEST} --ignored --quiet\n",
        exe.display()
    );
    fs::write(&wrapper, script).expect("write wrapper");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod wrapper");
    wrapper
}

fn runtime_paths(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

fn backend_config(sandbox: &TestSandbox) -> AppBackendConfig {
    let mut daemon_env: BTreeMap<String, String> = sandbox.env_vars();
    daemon_env.insert(CHILD_ENV.to_owned(), "1".to_owned());
    daemon_env.insert("SHELL".to_owned(), "/bin/sh".to_owned());
    AppBackendConfig {
        paths: runtime_paths(sandbox),
        autostart_daemon: true,
        reconnect_interval: Duration::from_millis(50),
        daemon_env,
        remote: None,
    }
}

#[derive(Default)]
struct EventLog {
    events: Vec<BackendEvent>,
    cursor: usize,
}

impl EventLog {
    fn take_match<T>(&mut self, pick: &impl Fn(&BackendEvent) -> Option<T>) -> Option<T> {
        let offset = self.events[self.cursor..]
            .iter()
            .position(|e| pick(e).is_some())?;
        let index = self.cursor + offset;
        self.cursor = index + 1;
        pick(&self.events[index])
    }
}

async fn next_event<T>(
    backend: &AppBackend,
    log: &mut EventLog,
    what: &str,
    pick: impl Fn(&BackendEvent) -> Option<T>,
) -> T {
    wait_until(
        Duration::from_secs(20),
        Duration::from_millis(10),
        what,
        || {
            while let Some(event) = backend.try_recv() {
                log.events.push(event);
            }
            let found = log.take_match(&pick);
            async move { found }
        },
    )
    .await
    .unwrap_or_else(|err| panic!("{err}; events seen: {:?}", log.events))
}

async fn spawn_sleeper(sandbox: &mut TestSandbox, client: &mut DaemonClient, name: &str) -> String {
    let spawned = client
        .session_spawn(&SessionSpawnParams {
            name: Some(name.to_owned()),
            command: vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
            cwd: Some(sandbox.root_dir().to_string_lossy().into_owned()),
            cols: Some(80),
            rows: Some(24),
            ..Default::default()
        })
        .await
        .expect("spawn session");
    if let wells_protocol::ProcessState::Running { pid } = spawned.session.process {
        sandbox.track_pgid(pid);
    }
    spawned.session.id.as_str().to_owned()
}

async fn daemon_pid(paths: &RuntimePaths) -> u32 {
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect daemon");
    client.status().await.expect("status").pid
}

fn pane_snapshot_for(event: &BackendEvent, pane: PaneId, session: &str) -> Option<()> {
    match event {
        BackendEvent::PaneSnapshot {
            pane_id,
            session_id,
            ..
        } if *pane_id == pane && session_id.as_str() == session => Some(()),
        _ => None,
    }
}

fn restart_event(event: &BackendEvent) -> Option<DaemonRestartEvent> {
    match event {
        BackendEvent::DaemonRestart(inner) => Some(inner.clone()),
        _ => None,
    }
}

async fn prepare(backend: &AppBackend, seen: &mut EventLog) -> Vec<RestartCandidate> {
    backend.send(BackendCommand::DaemonRestart(DaemonRestartCommand::Prepare));
    next_event(
        backend,
        seen,
        "restart candidates",
        |event| match restart_event(event)? {
            DaemonRestartEvent::Candidates(result) => Some(result.expect("candidates")),
            _ => None,
        },
    )
    .await
}

async fn run_restart(
    backend: &AppBackend,
    seen: &mut EventLog,
    selection: &RestartSelection,
) -> RestartReport {
    let started = Instant::now();
    backend.send(BackendCommand::DaemonRestart(DaemonRestartCommand::Run(
        selection.request(),
    )));
    let report = next_event(
        backend,
        seen,
        "restart finished",
        |event| match restart_event(event)? {
            DaemonRestartEvent::Finished(report) => Some(report),
            DaemonRestartEvent::Failed(message) => panic!("restart failed: {message}"),
            _ => None,
        },
    )
    .await;
    assert!(
        started.elapsed() < GRACEFUL_STOP_TIMEOUT / 2,
        "graceful stop must finish without hitting its timeout: {:?}",
        started.elapsed()
    );
    report
}

async fn failed_preserve_aborts_before_stopping(
    backend: &AppBackend,
    seen: &mut EventLog,
    paths: &RuntimePaths,
    keep_id: &str,
) {
    let pid_before = daemon_pid(paths).await;
    let target = |id: &str| RestartTarget {
        session_id: id.to_owned(),
        label: id.to_owned(),
    };
    let request = RestartRequest {
        enable: vec![target(keep_id), target("no-such-session")],
        keep: vec![target(keep_id)],
        ..RestartRequest::default()
    };
    backend.send(BackendCommand::DaemonRestart(DaemonRestartCommand::Run(
        request,
    )));
    let message = next_event(
        backend,
        seen,
        "preserve failure",
        |event| match restart_event(event)? {
            DaemonRestartEvent::Failed(message) => Some(message),
            DaemonRestartEvent::Finished(report) => panic!("must not restart: {report:?}"),
            _ => None,
        },
    )
    .await;
    assert!(message.contains("no-such-session"), "{message}");
    assert!(message.contains("The daemon was not stopped"), "{message}");
    assert_eq!(daemon_pid(paths).await, pid_before);
    assert!(
        !preserve_state(paths, keep_id).await.preserved,
        "rollback must undo keep"
    );
}

async fn preserve_state(paths: &RuntimePaths, session_id: &str) -> SessionPreserveResult {
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect daemon");
    client
        .session_preserve(&SessionPreserveParams {
            target: session_id.to_owned(),
            preserved: None,
            resume_cmd: None,
            clear_resume_cmd: false,
        })
        .await
        .expect("preserve query")
}

async fn recovered_from(paths: &RuntimePaths, session_id: &str) -> Option<String> {
    preserve_state(paths, session_id)
        .await
        .recovered_from_session_id
        .map(|id| id.as_str().to_owned())
}

async fn running_names(sandbox: &mut TestSandbox, paths: &RuntimePaths) -> Vec<String> {
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect new daemon");
    let listed = client
        .session_list(&SessionListParams {
            include_exited: false,
        })
        .await
        .expect("session list");
    for session in &listed.sessions {
        if let wells_protocol::ProcessState::Running { pid } = session.process {
            sandbox.track_pgid(pid);
        }
    }
    listed
        .sessions
        .iter()
        .filter_map(|session| session.name.clone())
        .collect()
}

fn assert_report(report: &RestartReport, keep_id: &str, drop_id: &str) -> String {
    assert_eq!(report.restored.len(), 1, "report: {report:?}");
    let restored = &report.restored[0];
    assert_eq!(restored.label, "keep");
    assert_eq!(restored.old_id, keep_id);
    assert_ne!(restored.new_id, keep_id);
    assert!(report.lost.is_empty(), "report: {report:?}");
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].session_id, drop_id);
    assert_eq!(report.version_warning, None);
    restored.new_id.clone()
}

fn assert_layout_remap(report: &RestartReport, keep_id: &str, new_id: &str) {
    let mut layout = WorkspaceLayout::default();
    let pane = layout.focused_pane_id();
    layout.assign_session_to_pane(pane, Some(keep_id.to_owned()));
    assert_eq!(remap_local_panes(&mut layout, &report.remap()), vec![pane]);
    assert_eq!(layout.session_for_pane(pane), Some(new_id));
}

struct Fixture {
    paths: RuntimePaths,
    backend: AppBackend,
    seen: EventLog,
    old_pid: u32,
    keep_id: String,
    drop_id: String,
}

const PANE: PaneId = PaneId(1);

async fn start_with_two_sessions(sandbox: &mut TestSandbox) -> Fixture {
    let paths = runtime_paths(sandbox);
    let backend = AppBackend::start_with_config(backend_config(sandbox));
    let mut seen = EventLog::default();
    next_event(&backend, &mut seen, "autostarted daemon", |event| {
        matches!(event, BackendEvent::Connected(true)).then_some(())
    })
    .await;
    let old_pid = daemon_pid(&paths).await;
    sandbox.track_pgid(old_pid);
    let mut client = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect daemon");
    let keep_id = spawn_sleeper(sandbox, &mut client, "keep").await;
    let drop_id = spawn_sleeper(sandbox, &mut client, "drop").await;
    drop(client);
    backend.send(BackendCommand::AttachPane {
        pane_id: PANE,
        target: keep_id.clone(),
    });
    next_event(&backend, &mut seen, "pane attached to keep", |event| {
        pane_snapshot_for(event, PANE, &keep_id)
    })
    .await;
    Fixture {
        paths,
        backend,
        seen,
        old_pid,
        keep_id,
        drop_id,
    }
}

async fn verify_new_daemon(
    sandbox: &mut TestSandbox,
    fx: &Fixture,
    report: &RestartReport,
    new_id: &str,
) {
    let new_pid = daemon_pid(&fx.paths).await;
    sandbox.track_pgid(new_pid);
    assert_ne!(
        new_pid, fx.old_pid,
        "a new daemon process must own the socket"
    );
    assert_eq!(
        recovered_from(&fx.paths, new_id).await.as_deref(),
        Some(fx.keep_id.as_str())
    );
    assert_eq!(
        running_names(sandbox, &fx.paths).await,
        vec!["keep".to_owned()]
    );
    assert_layout_remap(report, &fx.keep_id, new_id);
    assert!(fx.seen.events.iter().any(|event| matches!(
        restart_event(event),
        Some(DaemonRestartEvent::Progress(text)) if text == "Stopping the daemon…"
    )));
}

async fn restart_flow(sandbox: &mut TestSandbox) {
    let mut fx = start_with_two_sessions(sandbox).await;
    failed_preserve_aborts_before_stopping(&fx.backend, &mut fx.seen, &fx.paths, &fx.keep_id).await;
    let candidates = prepare(&fx.backend, &mut fx.seen).await;
    assert_eq!(candidates.len(), 2, "candidates: {candidates:?}");
    assert!(
        candidates
            .iter()
            .all(|c| !c.preserved && c.note().starts_with("reopens in"))
    );
    let selection = RestartSelection::new(candidates).toggled(&fx.drop_id);
    let report = run_restart(&fx.backend, &mut fx.seen, &selection).await;
    let new_id = assert_report(&report, &fx.keep_id, &fx.drop_id);
    next_event(
        &fx.backend,
        &mut fx.seen,
        "pane re-attached to recovered session",
        |event| pane_snapshot_for(event, PANE, &new_id),
    )
    .await;
    verify_new_daemon(sandbox, &fx, &report, &new_id).await;
    let Fixture { paths, backend, .. } = fx;
    drop(backend);
    stop_daemon(&paths, true, Duration::from_secs(5))
        .await
        .expect("stop new daemon");
}

#[test]
fn restart_aborts_on_preserve_failure_then_restores_selected_sessions_and_remaps_panes() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let wrapper = write_daemon_wrapper(&sandbox);
    unsafe {
        std::env::set_var(wells_app::backend::ENV_WELLS_BIN, &wrapper);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(restart_flow(&mut sandbox));
    sandbox.assert_no_leaks().expect("zero process leaks");
}

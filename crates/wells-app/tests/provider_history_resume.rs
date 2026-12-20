use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use wells_app::closed_tabs::{
    ClosedSession, PaneRestore, RestoreContext, UnavailableReason, plan_session,
};
use wells_app::{AppBackend, AppBackendConfig, BackendCommand, BackendEvent, PaneId};
use wells_core::provider_history::{
    HistoryRoots, HistoryRow, Provider, merge_rows, rescan_enabled, set_source_enabled,
};
use wells_core::{
    AgentRegistry, DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier,
    RuntimePaths, pid_path_for_socket,
};
use wells_protocol::{SessionInfo, SessionListParams, SessionReadParams, SessionSpawnParams};
use wells_test_harness::{
    FixtureSession, TestSandbox, wait_until, write_claude_session, write_codex_session,
    write_script,
};

const CLAUDE_ID: &str = "c-f59-int";
const CODEX_ID: &str = "0199a1b2-c3d4-4e5f-8a9b-0c1d2e3f4a5b";

fn runtime_paths_for(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

async fn start_daemon(
    paths: &RuntimePaths,
) -> tokio::task::JoinHandle<Result<(), wells_core::CoreError>> {
    let notifier: Arc<dyn Notifier> = Arc::new(MockNotifier::new());
    let server = DaemonServer::bind_with_notifier(
        paths.clone(),
        NotificationConfig {
            enabled: false,
            ..NotificationConfig::default()
        },
        notifier,
    )
    .await
    .expect("bind DaemonServer");
    tokio::spawn(async move { server.run().await })
}

async fn stop_daemon(
    paths: &RuntimePaths,
    task: tokio::task::JoinHandle<Result<(), wells_core::CoreError>>,
) {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect for shutdown");
    assert!(rpc.shutdown(true).await.expect("shutdown").shutting_down);
    drop(rpc);
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("server exit timeout")
        .expect("server join")
        .expect("server clean exit");
}

fn backend_for(paths: &RuntimePaths, search_path: &str) -> AppBackend {
    AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: BTreeMap::from([("PATH".to_owned(), search_path.to_owned())]),
        remote: None,
    })
}

async fn wait_event<T>(
    backend: &AppBackend,
    description: &'static str,
    mut pick: impl FnMut(BackendEvent) -> Option<T>,
) -> T {
    let mut found = None;
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        description,
        || {
            while found.is_none()
                && let Some(event) = backend.try_recv()
            {
                found = pick(event);
            }
            let done = found.is_some();
            async move { done.then_some(()) }
        },
    )
    .await
    .expect(description);
    found.expect("event")
}

async fn list(paths: &RuntimePaths) -> Vec<SessionInfo> {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect");
    rpc.session_list(&SessionListParams {
        include_exited: true,
    })
    .await
    .expect("list")
    .sessions
}

async fn read_text(paths: &RuntimePaths, target: &str) -> String {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect");
    rpc.session_read(&SessionReadParams {
        target: target.to_owned(),
        lines: Some(50),
        raw: false,
    })
    .await
    .map(|read| read.content)
    .unwrap_or_default()
}

fn plan(row: &HistoryRow, live: &[SessionInfo], search_path: &str) -> PaneRestore {
    let registry = AgentRegistry::builtin();
    plan_session(
        &ClosedSession::from_history(row, None),
        &RestoreContext {
            machine: None,
            online: true,
            live,
            search_path,
            registry: &registry,
        },
    )
}

fn imported_rows(sandbox: &TestSandbox, cwd: &str) -> Vec<HistoryRow> {
    let roots = HistoryRoots::under(&sandbox.root_dir().join("providers"));
    write_claude_session(
        &roots.claude,
        &FixtureSession::new(CLAUDE_ID, cwd, "Fix it"),
    )
    .expect("claude fixture");
    let gone = sandbox
        .root_dir()
        .join("gone")
        .to_string_lossy()
        .into_owned();
    write_codex_session(&roots.codex, &FixtureSession::new(CODEX_ID, &gone, "Retry"))
        .expect("codex fixture");
    for provider in Provider::ALL {
        set_source_enabled(sandbox.state_dir(), provider, true).expect("enable");
    }
    let report = rescan_enabled(sandbox.state_dir(), &roots, 1).expect("scan");
    assert_eq!(report.index.entries.len(), 2);
    merge_rows(&[], &report.index.entries, &AgentRegistry::builtin())
}

fn project_dir(sandbox: &TestSandbox) -> String {
    let cwd = sandbox.root_dir().join("proj");
    std::fs::create_dir_all(&cwd).expect("proj");
    cwd.to_string_lossy().into_owned()
}

fn resume(pane: u64, params: SessionSpawnParams, replaces: &str) -> BackendCommand {
    BackendCommand::ResumeIntoPane {
        pane_id: PaneId(pane),
        params: Box::new(params),
        replaces: replaces.to_owned(),
        cols: 100,
        rows: 30,
    }
}

async fn spawned_once(
    paths: &RuntimePaths,
    backend: &AppBackend,
    fake: &Path,
    cwd: &str,
) -> String {
    let session = wait_event(backend, "history resume spawned", |event| match event {
        BackendEvent::PaneSpawned {
            pane_id: PaneId(1),
            session,
        } => Some(*session),
        BackendEvent::PaneSpawnFailed { message, .. } => panic!("resume failed: {message}"),
        _ => None,
    })
    .await;
    assert_eq!(session.command[0], fake.to_string_lossy(), "fake CLI only");
    assert_eq!(session.cwd, cwd);
    assert_eq!(session.meta.agent_session_hash.as_deref(), Some(CLAUDE_ID));
    assert_eq!(session.meta.team_id, None);
    let id = session.id.as_str().to_owned();
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "fake claude printed its resume flag",
        || async {
            let text = read_text(paths, &id).await;
            text.contains(&format!("FAKE-CLAUDE --resume {CLAUDE_ID}"))
                .then_some(())
        },
    )
    .await
    .expect("fake output");
    id
}

async fn assert_second_resume_reuses(
    paths: &RuntimePaths,
    backend: &AppBackend,
    params: SessionSpawnParams,
    replaces: &str,
    id: &str,
) {
    assert!(backend.send(resume(2, params, replaces)));
    let matched = wait_event(
        backend,
        "daemon-side duplicate guard",
        |event| match event {
            BackendEvent::PaneMatchedRunning {
                pane_id: PaneId(2),
                session_id,
            } => Some(session_id),
            BackendEvent::PaneSpawned {
                pane_id: PaneId(2), ..
            } => panic!("a second copy started"),
            _ => None,
        },
    )
    .await;
    assert_eq!(matched, id);
    let running = list(paths)
        .await
        .iter()
        .filter(|s| !s.process.is_exited())
        .count();
    assert_eq!(running, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_imported_claude_session_resumes_once_in_its_folder_with_the_fake_cli() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let fake = write_script(
        sandbox.bin_dir(),
        "claude",
        r#"echo "FAKE-CLAUDE $*"; exec /bin/sleep 30"#,
    )
    .expect("fake claude");
    let search = format!("{}:/usr/bin:/bin", sandbox.bin_dir().display());
    let cwd = project_dir(&sandbox);
    let rows = imported_rows(&sandbox, &cwd);
    let claude = rows
        .iter()
        .find(|r| r.provider == Some(Provider::Claude))
        .expect("claude row");
    let server = start_daemon(&paths).await;

    let PaneRestore::Resume { params, replaces } = plan(claude, &list(&paths).await, &search)
    else {
        panic!("an imported session with a folder and a CLI is resumable");
    };
    assert_eq!(params.command[1..], ["--resume", CLAUDE_ID]);
    let backend = backend_for(&paths, &search);
    assert!(backend.send(resume(1, (*params).clone(), &replaces)));
    let id = spawned_once(&paths, &backend, &fake, &cwd).await;

    assert_eq!(
        plan(claude, &list(&paths).await, &search),
        PaneRestore::Reattach {
            session_id: id.clone()
        },
        "a running copy is reattached, never started again"
    );
    assert_second_resume_reuses(&paths, &backend, *params, &replaces, &id).await;

    drop(backend);
    stop_daemon(&paths, server).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_folders_and_missing_clis_are_explained_and_never_spawn() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let empty_bin = sandbox.root_dir().join("empty-bin");
    std::fs::create_dir_all(&empty_bin).expect("empty bin");
    let search = format!("{}:/usr/bin:/bin", empty_bin.display());
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let rows = imported_rows(&sandbox, &cwd);
    let server = start_daemon(&paths).await;
    let live = list(&paths).await;
    let reason = |provider| {
        let row = rows
            .iter()
            .find(|r| r.provider == Some(provider))
            .expect("row");
        match plan(row, &live, &search) {
            PaneRestore::Unavailable(found) => found.reason,
            other => panic!("{provider:?} must not resume: {other:?}"),
        }
    };
    assert_eq!(
        reason(Provider::Claude),
        UnavailableReason::MissingCli("claude".into())
    );
    let gone = sandbox
        .root_dir()
        .join("gone")
        .to_string_lossy()
        .into_owned();
    assert_eq!(reason(Provider::Codex), UnavailableReason::CwdMissing(gone));
    assert!(list(&paths).await.is_empty(), "nothing was started");

    stop_daemon(&paths, server).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

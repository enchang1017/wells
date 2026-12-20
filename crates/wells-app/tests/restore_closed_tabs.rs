use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use wells_app::closed_tabs::{
    ClosedSession, PaneRestore, RestoreContext, UnavailableReason, plan_session,
};
use wells_app::{AppBackend, AppBackendConfig, BackendCommand, BackendEvent, PaneId};
use wells_core::{
    AgentRegistry, DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier,
    RuntimePaths, TeamStore, pid_path_for_socket,
};
use wells_protocol::{
    AgentKind, SessionInfo, SessionKillParams, SessionListParams, SessionReadParams,
    SessionSpawnParams, TeamRole,
};
use wells_test_harness::{TestSandbox, wait_until, write_script};

const RESUME_ID: &str = "conv-f55";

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

fn plan(closed: &ClosedSession, live: &[SessionInfo], search_path: &str) -> PaneRestore {
    let registry = AgentRegistry::builtin();
    plan_session(
        closed,
        &RestoreContext {
            machine: None,
            online: true,
            live,
            search_path,
            registry: &registry,
        },
    )
}

fn resume_command(pane: u64, params: SessionSpawnParams, replaces: &str) -> BackendCommand {
    BackendCommand::ResumeIntoPane {
        pane_id: PaneId(pane),
        params: Box::new(params),
        replaces: replaces.to_owned(),
        cols: 100,
        rows: 30,
    }
}

async fn spawn_team_lead(paths: &RuntimePaths, fake: &Path, cwd: &str) -> (String, SessionInfo) {
    let store = TeamStore::open(paths).expect("team store");
    let team = store
        .create_team("Restore Crew", cwd, None, None)
        .expect("team");
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect");
    let lead = rpc
        .session_spawn(&SessionSpawnParams {
            name: Some("crew-lead".into()),
            command: vec![fake.to_string_lossy().into_owned()],
            cwd: Some(cwd.to_owned()),
            agent_kind: Some(AgentKind::Claude),
            team_id: Some(team.team_id.clone()),
            team_name: Some(team.name.clone()),
            role: Some(TeamRole::Lead),
            agent_session_hash: Some(RESUME_ID.into()),
            ..Default::default()
        })
        .await
        .expect("spawn lead")
        .session;
    store
        .add_member(&team.team_id, lead.id.clone(), true)
        .expect("member");
    (team.team_id, lead)
}

async fn kill(paths: &RuntimePaths, target: &str) {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect");
    rpc.session_kill(&SessionKillParams {
        target: target.to_owned(),
        grace_ms: Some(100),
        force: true,
    })
    .await
    .expect("kill");
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        "session exited",
        || async {
            let gone = list(paths)
                .await
                .iter()
                .any(|s| s.id.as_str() == target && s.process.is_exited());
            gone.then_some(())
        },
    )
    .await
    .expect("exited");
}

async fn assert_resumed(
    paths: &RuntimePaths,
    spawned: &SessionInfo,
    fake: &Path,
    cwd: &str,
    team_id: &str,
) -> String {
    assert_eq!(spawned.command[0], fake.to_string_lossy());
    assert_eq!(spawned.cwd, cwd);
    assert_eq!(spawned.name.as_deref(), Some("crew-lead"));
    assert_eq!(spawned.meta.team_id.as_deref(), Some(team_id));
    assert_eq!(spawned.meta.role, TeamRole::Lead);
    assert_eq!(spawned.meta.agent_session_hash.as_deref(), Some(RESUME_ID));
    let new_id = spawned.id.as_str().to_owned();
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "fake agent printed its resume flag",
        || async {
            let text = read_text(paths, &new_id).await;
            text.contains(&format!("FAKE-CLAUDE --resume {RESUME_ID}"))
                .then_some(())
        },
    )
    .await
    .expect("fake output");
    new_id
}

fn assert_team_rejoined(paths: &RuntimePaths, team_id: &str, lead: &SessionInfo, new_id: &str) {
    let team = TeamStore::open(paths)
        .expect("store")
        .load(team_id)
        .expect("load")
        .expect("team");
    assert!(
        team.archived_at_ms.is_none(),
        "rejoining un-archives the team"
    );
    assert_eq!(
        team.lead_session_id.as_ref().map(|id| id.as_str()),
        Some(new_id)
    );
    assert!(!team.member_session_ids.contains(&lead.id));
}

async fn assert_second_restore_reuses(
    paths: &RuntimePaths,
    backend: &AppBackend,
    params: SessionSpawnParams,
    replaces: &str,
    new_id: &str,
) {
    assert!(backend.send(resume_command(2, params, replaces)));
    let matched = wait_event(
        backend,
        "second restore reuses the copy",
        |event| match event {
            BackendEvent::PaneMatchedRunning {
                pane_id: PaneId(2),
                session_id,
            } => Some(session_id),
            BackendEvent::PaneSpawned {
                pane_id: PaneId(2), ..
            } => {
                panic!("a second copy was started")
            }
            _ => None,
        },
    )
    .await;
    assert_eq!(matched, new_id);
    let running: Vec<_> = list(paths)
        .await
        .into_iter()
        .filter(|s| !s.process.is_exited())
        .collect();
    assert_eq!(running.len(), 1, "exactly one copy runs");
}

async fn end_and_plan(
    paths: &RuntimePaths,
    lead: &SessionInfo,
    team_id: &str,
    search: &str,
    fake: &Path,
) -> (Box<SessionSpawnParams>, String) {
    let closed = ClosedSession::from_info(lead);
    kill(paths, lead.id.as_str()).await;
    TeamStore::open(paths)
        .expect("store")
        .archive_team(team_id)
        .expect("archive");
    let PaneRestore::Resume { params, replaces } = plan(&closed, &list(paths).await, search) else {
        panic!("an ended agent with a resume id is resumed");
    };
    assert_eq!(params.command[0], fake.to_string_lossy(), "fake CLI only");
    assert!(params.command[0].starts_with(&*fake.parent().expect("bin").to_string_lossy()));
    assert_eq!(params.command[1..], ["--resume", RESUME_ID]);
    (params, replaces)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closed_agent_resumes_once_with_the_fake_cli_and_rejoins_its_archived_team() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let fake = write_script(
        sandbox.bin_dir(),
        "claude",
        r#"echo "FAKE-CLAUDE $*"; exec /bin/sleep 30"#,
    )
    .expect("fake claude");
    let search = format!("{}:/usr/bin:/bin", sandbox.bin_dir().display());
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let server = start_daemon(&paths).await;
    let (team_id, lead) = spawn_team_lead(&paths, &fake, &cwd).await;
    let closed = ClosedSession::from_info(&lead);

    let live = list(&paths).await;
    assert_eq!(
        plan(&closed, &live, &search),
        PaneRestore::Reattach {
            session_id: lead.id.as_str().to_owned()
        },
        "running work is reattached while the close is still in flight"
    );

    let (params, replaces) = end_and_plan(&paths, &lead, &team_id, &search, &fake).await;

    let backend = backend_for(&paths, &search);
    assert!(backend.send(resume_command(1, (*params).clone(), &replaces)));
    let spawned = wait_event(&backend, "resumed pane spawned", |event| match event {
        BackendEvent::PaneSpawned {
            pane_id: PaneId(1),
            session,
        } => Some(*session),
        BackendEvent::PaneSpawnFailed { message, .. } => panic!("resume failed: {message}"),
        _ => None,
    })
    .await;
    let new_id = assert_resumed(&paths, &spawned, &fake, &cwd, &team_id).await;

    assert_team_rejoined(&paths, &team_id, &lead, &new_id);

    assert_second_restore_reuses(&paths, &backend, *params, &replaces, &new_id).await;

    drop(backend);
    stop_daemon(&paths, server).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

async fn assert_refused(backend: &AppBackend, pane: u64, params: SessionSpawnParams, needle: &str) {
    assert!(backend.send(resume_command(pane, params, "gone")));
    let message = wait_event(backend, "resume refused", |event| match event {
        BackendEvent::PaneSpawnFailed { pane_id, message } if pane_id == PaneId(pane) => {
            Some(message)
        }
        BackendEvent::PaneSpawned { .. } => panic!("nothing may spawn"),
        _ => None,
    })
    .await;
    assert!(message.contains(needle), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_cli_relative_commands_and_deleted_folders_never_spawn() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let empty_bin = sandbox.root_dir().join("empty-bin");
    fs::create_dir_all(&empty_bin).expect("empty bin");
    let search = format!("{}:/usr/bin:/bin", empty_bin.display());
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let fake = write_script(sandbox.bin_dir(), "claude", "exec /bin/sleep 30").expect("fake");
    let server = start_daemon(&paths).await;
    let (_, lead) = spawn_team_lead(&paths, &fake, &cwd).await;
    kill(&paths, lead.id.as_str()).await;
    let mut closed = ClosedSession::from_info(&lead);
    closed.command = vec!["claude".into()];

    let live = list(&paths).await;
    let PaneRestore::Unavailable(missing) = plan(&closed, &live, &search) else {
        panic!("claude is not on the restricted PATH");
    };
    assert_eq!(
        missing.reason,
        UnavailableReason::MissingCli("claude".into())
    );

    let backend = backend_for(&paths, &search);
    let relative = SessionSpawnParams {
        command: vec!["claude".into(), "--resume".into(), RESUME_ID.into()],
        cwd: Some(cwd.clone()),
        agent_kind: Some(AgentKind::Claude),
        ..Default::default()
    };
    let gone_dir = sandbox.root_dir().join("deleted-worktree");
    let deleted = SessionSpawnParams {
        command: vec![fake.to_string_lossy().into_owned()],
        cwd: Some(gone_dir.to_string_lossy().into_owned()),
        agent_kind: Some(AgentKind::Claude),
        ..Default::default()
    };
    assert_refused(&backend, 5, relative, "not an executable absolute path").await;
    assert_refused(&backend, 6, deleted, "no longer exists").await;
    assert_eq!(list(&paths).await.len(), 1, "no session was started");

    drop(backend);
    stop_daemon(&paths, server).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

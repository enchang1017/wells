use std::fs;
use std::sync::Arc;
use std::time::Duration;

use wells_app::{AppBackend, AppBackendConfig, AppState, BackendCommand, BackendEvent};
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    TeamStore, pid_path_for_socket,
};
use wells_protocol::{
    AgentKind, SessionId, SessionKillParams, SessionRemoveParams, SessionSpawnParams, TeamRole,
};
use wells_test_harness::{TestSandbox, wait_until};

type DaemonTask = tokio::task::JoinHandle<Result<(), wells_core::CoreError>>;

fn runtime_paths_for(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

async fn start_daemon(paths: &RuntimePaths) -> DaemonTask {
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

async fn stop_daemon(paths: &RuntimePaths, task: DaemonTask) {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect for shutdown");
    rpc.shutdown(true).await.expect("server.shutdown");
    drop(rpc);
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("server exit timeout")
        .expect("join")
        .expect("clean exit");
    wait_until(
        Duration::from_secs(2),
        Duration::from_millis(10),
        "socket unlinked",
        || {
            let gone = fs::symlink_metadata(&paths.socket_path).is_err()
                && fs::symlink_metadata(&paths.pid_path).is_err();
            async move { gone.then_some(()) }
        },
    )
    .await
    .expect("daemon files cleaned up");
}

fn drain(backend: &AppBackend, state: &mut AppState) {
    while let Some(ev) = backend.try_recv() {
        match ev {
            BackendEvent::Connected(c) => state.daemon_connected = c,
            BackendEvent::SessionsReplaced(s) => {
                state.apply_sessions(s);
            }
            BackendEvent::DaemonEvent(e) => {
                state.apply_event(&e);
            }
            BackendEvent::HistoryLoaded { sessions, teams } => {
                state.history.apply_loaded(sessions, teams);
            }
            BackendEvent::Banner(m) => state.status_banner = Some(m),
            _ => {}
        }
    }
}

async fn wait_state(
    backend: &AppBackend,
    state: &mut AppState,
    what: &'static str,
    mut pred: impl FnMut(&AppState) -> bool,
) {
    let res = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(10),
        what,
        || {
            drain(backend, state);
            let ok = pred(state);
            async move { ok.then_some(()) }
        },
    )
    .await;
    if let Err(err) = res {
        panic!(
            "{err}; banner={:?}; sessions={:?}",
            state.status_banner, state.sessions
        );
    }
}

fn member(name: Option<&str>, cwd: &str, team_id: &str, role: TeamRole) -> SessionSpawnParams {
    SessionSpawnParams {
        name: name.map(str::to_owned),
        command: vec!["/bin/sh".into()],
        cwd: Some(cwd.to_owned()),
        agent_kind: Some(AgentKind::Shell),
        team_id: Some(team_id.to_owned()),
        team_name: Some("Crew".into()),
        role: Some(role),
        ..Default::default()
    }
}

async fn join(
    rpc: &mut DaemonClient,
    store: &TeamStore,
    team_id: &str,
    params: SessionSpawnParams,
) -> SessionId {
    let lead = params.role == Some(TeamRole::Lead);
    let id = rpc.session_spawn(&params).await.expect("spawn").session.id;
    store
        .add_member(team_id, id.clone(), lead)
        .expect("add member");
    id
}

async fn revive_with_app(paths: &RuntimePaths, team_id: &str, running: usize) -> AppState {
    let backend = AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: std::collections::BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_owned(),
            paths
                .state_dir
                .join("claude-config")
                .to_string_lossy()
                .into_owned(),
        )]),
        remote: None,
    });
    let mut state = AppState::default();
    wait_state(&backend, &mut state, "connected", |s| s.daemon_connected).await;
    backend.send(BackendCommand::ReviveTeam {
        team_id: team_id.to_owned(),
    });
    wait_state(&backend, &mut state, "revive summary", |s| {
        s.status_banner
            .as_deref()
            .is_some_and(|b| b.starts_with("Revived team"))
    })
    .await;
    wait_state(&backend, &mut state, "history and sessions synced", |s| {
        !s.history.teams.is_empty()
            && s.sessions.iter().filter(|x| x.process.is_running()).count() == running
    })
    .await;
    state
}

fn running_names(state: &AppState) -> Vec<Option<String>> {
    let mut names: Vec<Option<String>> = state
        .sessions
        .iter()
        .filter(|s| s.process.is_running())
        .map(|s| s.name.clone())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revive_team_after_daemon_restart_skips_members_the_user_killed() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let daemon = start_daemon(&paths).await;
    let store = TeamStore::open(&paths).expect("store");
    let team = store.create_team("Crew", &cwd, None, None).expect("team");
    let tid = team.team_id.as_str();
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("rpc");
    let lead = join(
        &mut rpc,
        &store,
        tid,
        member(Some("lead"), &cwd, tid, TeamRole::Lead),
    )
    .await;
    let worker = join(
        &mut rpc,
        &store,
        tid,
        member(None, &cwd, tid, TeamRole::Worker),
    )
    .await;
    let killed = join(
        &mut rpc,
        &store,
        tid,
        member(Some("k"), &cwd, tid, TeamRole::Worker),
    )
    .await;
    rpc.session_kill(&SessionKillParams {
        target: killed.to_string(),
        grace_ms: Some(100),
        force: true,
    })
    .await
    .expect("kill");
    drop(rpc);
    stop_daemon(&paths, daemon).await;
    let daemon = start_daemon(&paths).await;

    let state = revive_with_app(&paths, tid, 2).await;
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Revived team Crew: 2 started, 1 skipped (manually stopped)")
    );
    assert_eq!(running_names(&state), vec![None, Some("lead".to_owned())]);
    let new_lead = state
        .sessions
        .iter()
        .find(|s| s.name.as_deref() == Some("lead"))
        .expect("lead");
    assert_eq!(new_lead.meta.team_id.as_deref(), Some(tid));
    assert_eq!(new_lead.meta.role, TeamRole::Lead);
    let new_worker = state.sessions.iter().find(|s| s.name.is_none()).expect("w");
    assert_eq!(
        new_worker.meta.parent_session_id.as_ref(),
        Some(&new_lead.id)
    );
    let saved = store.load(tid).expect("load").expect("team");
    assert_eq!(saved.lead_session_id.as_ref(), Some(&new_lead.id));
    assert!(saved.member_session_ids.contains(&killed));
    assert!(!saved.member_session_ids.contains(&lead));
    assert!(!saved.member_session_ids.contains(&worker));

    stop_daemon(&paths, daemon).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revive_team_reports_missing_folders_and_renames_taken_names() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let worktree = sandbox.root_dir().join("wt");
    fs::create_dir_all(&worktree).expect("worktree dir");
    let wt = worktree.to_string_lossy().into_owned();
    let daemon = start_daemon(&paths).await;
    let store = TeamStore::open(&paths).expect("store");
    let team = store.create_team("Crew", &cwd, None, None).expect("team");
    let tid = team.team_id.as_str();
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("rpc");
    join(
        &mut rpc,
        &store,
        tid,
        member(None, &cwd, tid, TeamRole::Lead),
    )
    .await;
    let first = join(
        &mut rpc,
        &store,
        tid,
        member(Some("dup"), &cwd, tid, TeamRole::Worker),
    )
    .await;
    rpc.session_remove(&SessionRemoveParams {
        target: first.to_string(),
        force: true,
    })
    .await
    .expect("remove first dup");
    join(
        &mut rpc,
        &store,
        tid,
        member(Some("dup"), &cwd, tid, TeamRole::Worker),
    )
    .await;
    join(
        &mut rpc,
        &store,
        tid,
        member(Some("busy"), &cwd, tid, TeamRole::Worker),
    )
    .await;
    join(
        &mut rpc,
        &store,
        tid,
        member(None, &wt, tid, TeamRole::Worker),
    )
    .await;
    drop(rpc);
    stop_daemon(&paths, daemon).await;
    fs::remove_dir_all(&worktree).expect("remove worktree");
    let daemon = start_daemon(&paths).await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("rpc");
    rpc.session_spawn(&member(
        Some("busy"),
        &cwd,
        "other-000001",
        TeamRole::Worker,
    ))
    .await
    .expect("unrelated busy");
    drop(rpc);

    let state = revive_with_app(&paths, tid, 4).await;
    assert_eq!(
        state.status_banner.as_deref(),
        Some(
            "Revived team Crew: 3 started, 1 skipped (manually stopped), \
             1 skipped (folder missing)"
        )
    );
    assert_eq!(
        running_names(&state),
        vec![
            None,
            Some("busy".to_owned()),
            Some("busy-revived".to_owned()),
            Some("dup".to_owned()),
        ]
    );

    stop_daemon(&paths, daemon).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

struct Child<'a> {
    name: &'a str,
    team_id: Option<&'a str>,
    kind: AgentKind,
    command: &'a [&'a str],
}

fn child(spec: &Child<'_>, cwd: &str, parent: &SessionId) -> SessionSpawnParams {
    let Child {
        name,
        team_id,
        kind,
        command,
    } = spec;
    SessionSpawnParams {
        name: Some((*name).to_owned()),
        command: command.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd: Some(cwd.to_owned()),
        agent_kind: Some(kind.clone()),
        team_id: team_id.map(str::to_owned),
        parent_session_id: Some(parent.clone()),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revive_team_brings_back_children_started_inside_the_team_as_members() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let daemon = start_daemon(&paths).await;
    let store = TeamStore::open(&paths).expect("store");
    let team = store.create_team("Crew", &cwd, None, None).expect("team");
    let tid = team.team_id.as_str();
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("rpc");
    let lead = join(
        &mut rpc,
        &store,
        tid,
        member(Some("lead"), &cwd, tid, TeamRole::Lead),
    )
    .await;
    let old = join(
        &mut rpc,
        &store,
        tid,
        member(Some("old"), &cwd, tid, TeamRole::Worker),
    )
    .await;
    rpc.session_kill(&SessionKillParams {
        target: old.to_string(),
        grace_ms: Some(100),
        force: true,
    })
    .await
    .expect("kill old member");
    let children = [
        Child {
            name: "run-child",
            team_id: None,
            kind: AgentKind::Codex,
            command: &["/bin/sh"],
        },
        Child {
            name: "run-team",
            team_id: Some(tid),
            kind: AgentKind::Shell,
            command: &["/bin/sh", "-l"],
        },
        Child {
            name: "run-cmd",
            team_id: None,
            kind: AgentKind::Shell,
            command: &["/bin/sleep", "30"],
        },
    ];
    for spec in &children {
        let (name, team) = (spec.name, spec.team_id);
        let spawned = rpc
            .session_spawn(&child(spec, &cwd, &lead))
            .await
            .expect("child spawn")
            .session;
        assert_eq!(
            spawned.meta.team_id.as_deref(),
            Some(tid),
            "{name} joins the team"
        );
        if team.is_none() {
            assert_eq!(spawned.meta.role, TeamRole::Worker);
        }
        let registered = store.load(tid).expect("load").expect("team");
        assert!(
            registered.member_session_ids.contains(&spawned.id),
            "{name}"
        );
    }
    drop(rpc);
    stop_daemon(&paths, daemon).await;
    let daemon = start_daemon(&paths).await;

    let state = revive_with_app(&paths, tid, 3).await;
    assert_eq!(
        state.status_banner.as_deref(),
        Some(
            "Revived team Crew: 3 started, 1 skipped (manually stopped), \
             1 skipped (command, not an agent); run-child: no saved conversation, started fresh"
        )
    );
    assert_eq!(
        running_names(&state),
        vec![
            Some("lead".to_owned()),
            Some("run-child".to_owned()),
            Some("run-team".to_owned()),
        ]
    );
    let new_lead = state
        .sessions
        .iter()
        .find(|s| s.name.as_deref() == Some("lead"))
        .expect("lead");
    let members: Vec<&str> = state
        .team_member_sessions(tid)
        .into_iter()
        .filter(|s| s.process.is_running())
        .filter_map(|s| s.name.as_deref())
        .collect();
    assert_eq!(members.len(), 3, "dashboard members: {members:?}");
    for session in state
        .sessions
        .iter()
        .filter(|s| s.name.as_deref() != Some("lead"))
    {
        assert_eq!(session.meta.parent_session_id.as_ref(), Some(&new_lead.id));
        assert_eq!(session.meta.role, TeamRole::Worker);
    }
    assert!(state.teams_to_archive().is_empty());
    let saved = store.load(tid).expect("load").expect("team");
    assert_eq!(saved.member_session_ids.len(), 5);

    stop_daemon(&paths, daemon).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

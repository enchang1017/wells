use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use wells_app::relaunch::{
    Overlay, RestoreManifest, SurfaceSnapshot, UiSnapshot, ViewParts, finish_manifest,
    incomplete_manifest_path, load_manifest, manifest_path, missing_items, relaunch_command,
    write_manifest,
};
use wells_app::state::note_live_pane;
use wells_app::tool_tab::ToolKind;
use wells_app::{
    AppBackend, AppBackendConfig, AppState, BackendCommand, BackendEvent, SplitAxis,
    WorkspaceLayout,
};
use wells_core::{
    AgentRegistry, DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier,
    RuntimePaths, pid_path_for_socket,
};
use wells_protocol::{AgentKind, ProcessState, SessionId, SessionKillParams, SessionSpawnParams};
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
}

fn backend(paths: &RuntimePaths) -> AppBackend {
    AppBackend::start_with_config(AppBackendConfig {
        paths: paths.clone(),
        autostart_daemon: false,
        reconnect_interval: Duration::from_millis(50),
        daemon_env: BTreeMap::new(),
        remote: None,
    })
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
            BackendEvent::PaneSnapshot {
                pane_id,
                session_id,
                ..
            } => {
                note_live_pane(
                    &mut state.live_panes,
                    &state.layout,
                    pane_id,
                    session_id.as_str(),
                );
            }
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
        panic!("{err}; sessions={:?}", state.sessions);
    }
}

async fn spawn(rpc: &mut DaemonClient, name: &str, cwd: &str) -> SessionId {
    let params = SessionSpawnParams {
        name: Some(name.to_owned()),
        command: vec!["/bin/sleep".into(), "30".into()],
        cwd: Some(cwd.to_owned()),
        agent_kind: Some(AgentKind::Shell),
        ..Default::default()
    };
    rpc.session_spawn(&params).await.expect("spawn").session.id
}

async fn attach_all(backend: &AppBackend, state: &mut AppState) {
    let bound: Vec<_> = state
        .layout
        .all_pane_ids()
        .into_iter()
        .filter_map(|pane| {
            let session = state.layout.session_for_pane(pane)?.to_owned();
            let running = state
                .session_by_id(&session)
                .is_some_and(|s| s.process.is_running());
            running.then_some((pane, session))
        })
        .collect();
    for (pane_id, target) in &bound {
        assert!(backend.send(BackendCommand::AttachPane {
            pane_id: *pane_id,
            target: target.clone(),
        }));
    }
    wait_state(backend, state, "every bound pane attached", |s| {
        bound.iter().all(|(p, id)| s.live_panes.get(p) == Some(id))
    })
    .await;
}

fn pids(state: &AppState) -> BTreeMap<String, u32> {
    state
        .sessions
        .iter()
        .filter_map(|s| match s.process {
            ProcessState::Running { pid } => Some((s.id.as_str().to_owned(), pid)),
            _ => None,
        })
        .collect()
}

fn view_parts() -> ViewParts {
    let mut ui = UiSnapshot {
        surface: SurfaceSnapshot::Dashboard("team-1".into()),
        settings: Some("Updates".into()),
        ..UiSnapshot::default()
    };
    ui.overlays.insert(Overlay::InspectorTimeline);
    ViewParts {
        ui,
        ..ViewParts::default()
    }
}

async fn app_before_update(paths: &RuntimePaths, s1: &SessionId, s2: &SessionId) -> AppState {
    let mut layout = WorkspaceLayout::default();
    let first = layout.focused_pane_id();
    layout.assign_session_to_pane(first, Some(s1.to_string()));
    let second = layout.split_focused(SplitAxis::Vertical);
    layout.assign_session_to_pane(second, Some(s2.to_string()));
    layout.new_tab(Some("notes".into()));
    layout.pin_tool(ToolKind::Git);
    layout.select_tab(0);
    let mut state = AppState::with_registry(layout, AgentRegistry::builtin());
    let backend = backend(paths);
    wait_state(&backend, &mut state, "sessions listed", |s| {
        s.daemon_connected && s.sessions.len() == 2
    })
    .await;
    attach_all(&backend, &mut state).await;
    state.quick_reply = "ship it after".into();
    state.history.query = "deploy".into();
    state
}

async fn app_after_update(paths: &RuntimePaths) -> (AppState, RestoreManifest) {
    let expected = load_manifest(&paths.state_dir)
        .expect("readable manifest")
        .expect("manifest present");
    let mut state = AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
    expected.apply_to_state(&mut state);
    let backend = backend(paths);
    wait_state(&backend, &mut state, "reconnected", |s| {
        s.daemon_connected && s.sessions.iter().any(|x| x.process.is_running())
    })
    .await;
    attach_all(&backend, &mut state).await;
    (state, expected)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshot_restores_identically_against_the_same_live_daemon() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let daemon = start_daemon(&paths).await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("rpc");
    let s1 = spawn(&mut rpc, "api", &cwd).await;
    let s2 = spawn(&mut rpc, "web", &cwd).await;
    drop(rpc);

    let before = app_before_update(&paths, &s1, &s2).await;
    let manifest = RestoreManifest::capture(&before, view_parts(), 1);
    assert_eq!(manifest.attached.len(), 2);
    write_manifest(&paths.state_dir, &manifest).expect("write manifest");

    let (after, expected) = app_after_update(&paths).await;
    let actual = RestoreManifest::capture(&after, view_parts(), 2);
    assert_eq!(missing_items(&expected, &actual), Vec::<String>::new());
    assert_eq!(after.layout.spaces, before.layout.spaces);
    assert_eq!(after.quick_reply, "ship it after");
    assert_eq!(after.history.query, "deploy");
    assert_eq!(pids(&after), pids(&before), "sessions were not restarted");
    assert_eq!(pids(&after).len(), 2);

    finish_manifest(&paths.state_dir, true).expect("finish");
    assert!(!manifest_path(&paths.state_dir).exists());
    stop_daemon(&paths, daemon).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_names_a_session_that_ended_while_wells_was_closed() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let cwd = sandbox.root_dir().to_string_lossy().into_owned();
    let daemon = start_daemon(&paths).await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("rpc");
    let s1 = spawn(&mut rpc, "api", &cwd).await;
    let s2 = spawn(&mut rpc, "web", &cwd).await;

    let before = app_before_update(&paths, &s1, &s2).await;
    write_manifest(
        &paths.state_dir,
        &RestoreManifest::capture(&before, view_parts(), 1),
    )
    .expect("write manifest");
    rpc.session_kill(&SessionKillParams {
        target: s2.to_string(),
        grace_ms: Some(100),
        force: true,
    })
    .await
    .expect("kill");
    drop(rpc);

    let (after, expected) = app_after_update(&paths).await;
    let missing = missing_items(
        &expected,
        &RestoreManifest::capture(&after, view_parts(), 2),
    );
    assert_eq!(missing, vec!["Session web (no longer running)".to_owned()]);
    assert_eq!(
        pids(&after).get(s1.as_str()),
        pids(&before).get(s1.as_str())
    );

    finish_manifest(&paths.state_dir, false).expect("finish");
    assert!(incomplete_manifest_path(&paths.state_dir).exists());
    assert_eq!(load_manifest(&paths.state_dir), Ok(None));
    stop_daemon(&paths, daemon).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

fn fake_opener(dir: &Path, out: &Path, old_pid: u32) -> std::path::PathBuf {
    let script = dir.join("fake-open");
    let body = format!(
        "#!/bin/sh\nif kill -0 {old_pid} 2>/dev/null; then s=alive; else s=gone; fi\n\
         printf '%s %s' \"$s\" \"$1\" > '{}'\n",
        out.display()
    );
    fs::write(&script, body).expect("write opener");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    script
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relauncher_opens_the_app_only_after_the_old_process_exits() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let out = sandbox.root_dir().join("opened");
    let app = sandbox.root_dir().join("Apps dir").join("Wells.app");
    let mut old_app = std::process::Command::new("/bin/sleep")
        .arg("0.3")
        .spawn()
        .expect("old app");
    let opener = fake_opener(sandbox.root_dir(), &out, old_app.id());
    let mut relauncher = relaunch_command(&opener, &app, old_app.id())
        .spawn()
        .expect("relauncher");
    assert!(old_app.wait().expect("old app exits").success());
    let opened = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "opener ran",
        || {
            let text = fs::read_to_string(&out).ok().filter(|t| !t.is_empty());
            async move { text }
        },
    )
    .await
    .expect("opened");
    assert_eq!(opened, format!("gone {}", app.display()));
    assert!(relauncher.wait().expect("relauncher exits").success());
    sandbox.assert_no_leaks().expect("no leaks");
}

#[test]
fn an_unreadable_manifest_is_set_aside_with_a_message() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let dir = sandbox.state_dir().to_path_buf();
    assert_eq!(load_manifest(&dir), Ok(None));
    fs::create_dir_all(manifest_path(&dir).parent().expect("parent")).expect("dir");
    fs::write(manifest_path(&dir), "{ not json").expect("garbage");
    let err = load_manifest(&dir).expect_err("invalid");
    assert!(
        err.contains("Could not restore the previous session"),
        "{err}"
    );
    assert!(
        !manifest_path(&dir).exists(),
        "set aside, not applied again"
    );
    assert_eq!(load_manifest(&dir), Ok(None));
    sandbox.assert_no_leaks().expect("no leaks");
}

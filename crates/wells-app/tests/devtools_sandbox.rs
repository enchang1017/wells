use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use wells_app::devtools::{
    DescribeKind, DevToolsEnv, KubeTarget, ResourceSnapshot, SessionRoot, SourceStatus, Tool,
    check_argv, load_container_inspect, load_container_logs, load_containers, load_contexts,
    load_describe, load_pod_logs, load_ports, load_resources, load_snapshot,
};
use wells_app::review::CancelToken;
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    pid_path_for_socket,
};
use wells_protocol::{ProcessState, SessionListParams, SessionSpawnParams};
use wells_test_harness::{
    FAKE_SECRET, FAKE_TOKEN, FakeDevTools, TestSandbox, is_process_alive, wait_until,
    wait_until_blocking,
};

const NOW: i64 = 1_767_225_600_000;

fn setup() -> (TestSandbox, FakeDevTools, DevToolsEnv) {
    let sandbox = TestSandbox::new().expect("sandbox");
    let fake = FakeDevTools::create(sandbox.root_dir()).expect("fakes");
    let env = DevToolsEnv {
        search_path: fake.search_path(),
        home: Some(fake.home.clone()),
        kubeconfig: Some(fake.kubeconfig.display().to_string()),
        timeout: Duration::from_secs(5),
        max_bytes: 1024 * 1024,
    };
    (sandbox, fake, env)
}

fn assert_allowlisted(fake: &FakeDevTools, tool: Tool, name: &str) -> usize {
    let calls = fake.calls(name);
    for argv in &calls {
        check_argv(tool, argv).unwrap_or_else(|e| panic!("{name} got {argv:?}: {e}"));
    }
    calls.len()
}

#[test]
fn kubectl_loaders_send_only_allowlisted_read_only_argv_to_a_fake_cluster() {
    let (_sandbox, fake, env) = setup();
    let cancel = CancelToken::default();
    let contexts = load_contexts(&env, &cancel).expect("contexts");
    assert_eq!(contexts.names, vec!["dev", "prod"]);
    assert_eq!(contexts.current.as_deref(), Some("dev"));
    let target = KubeTarget::new(Some("prod"), "web");
    let snapshot = load_snapshot(&env, &target, NOW, &cancel).expect("snapshot");
    let pods = snapshot.pods.expect("pods");
    assert_eq!(pods[1].status, "CrashLoopBackOff");
    assert_eq!(
        snapshot.secrets.expect("secrets"),
        vec!["db-creds", "tls-cert"]
    );
    let events = snapshot.events.expect("events");
    assert!(!events[0].message.contains(FAKE_TOKEN));
    let described =
        load_describe(&env, &target, DescribeKind::Pod, "api-1", &cancel).expect("describe");
    assert!(
        !described.contains(FAKE_SECRET) && !described.contains("db.internal"),
        "{described}"
    );
    let logs = load_pod_logs(&env, &target, "api-1", None, 100, &cancel).expect("logs");
    assert_eq!(logs.len(), 4);
    assert!(
        logs.iter()
            .all(|l| !l.contains(FAKE_SECRET) && !l.contains(FAKE_TOKEN)),
        "{logs:?}"
    );
    let total = assert_allowlisted(&fake, Tool::Kubectl, "kubectl");
    assert_eq!(total, 2 + 6 + 2);
    let calls = fake.calls("kubectl");
    assert!(
        calls[2..]
            .iter()
            .all(|argv| argv.contains(&"--context=prod".to_owned()))
    );
    assert!(calls.iter().flatten().all(|a| a != "use-context"));
    assert!(
        !calls.iter().any(|argv| argv.contains(&"secrets".to_owned())
            && argv.contains(&"--output=json".to_owned()))
    );
    let expected_env = format!("{}|{}", fake.kubeconfig.display(), fake.home.display());
    assert!(fake.envs("kubectl").iter().all(|e| *e == expected_env));
}

#[test]
fn rbac_and_disconnects_become_grey_states_without_retrying() {
    let (_sandbox, fake, env) = setup();
    let cancel = CancelToken::default();
    let target = KubeTarget::new(Some("dev"), "default");
    fake.set_error(
        "kubectl",
        "get_secrets",
        "Error from server (Forbidden): secrets is forbidden: User \"dev\" cannot list resource \"secrets\"",
    )
    .expect("rbac");
    let snapshot = load_snapshot(&env, &target, NOW, &cancel).expect("partial snapshot");
    assert!(snapshot.pods.is_ok());
    assert!(matches!(snapshot.secrets, Err(SourceStatus::Denied(_))));
    fake.set_mode("kubectl", "forbidden").expect("mode");
    let before = fake.calls("kubectl").len();
    assert!(
        matches!(load_snapshot(&env, &target, NOW, &cancel), Ok(s) if matches!(s.pods, Err(SourceStatus::Denied(_))))
    );
    fake.set_mode("kubectl", "unreachable").expect("mode");
    let mid = fake.calls("kubectl").len();
    assert!(matches!(
        load_snapshot(&env, &target, NOW, &cancel),
        Err(SourceStatus::Unreachable(_))
    ));
    assert_eq!(
        fake.calls("kubectl").len(),
        mid + 1,
        "an unreachable cluster stops after one call"
    );
    assert!(mid > before);
    assert_allowlisted(&fake, Tool::Kubectl, "kubectl");
}

#[test]
fn missing_kubeconfig_kubectl_or_docker_daemon_are_explained_without_running_kubectl() {
    let (_sandbox, fake, env) = setup();
    let cancel = CancelToken::default();
    let no_config = DevToolsEnv {
        kubeconfig: Some(fake.home.join("missing.yaml").display().to_string()),
        ..env.clone()
    };
    let calls = fake.calls("kubectl").len();
    assert!(matches!(
        load_contexts(&no_config, &cancel),
        Err(SourceStatus::NoConfig(_))
    ));
    let target = KubeTarget::new(Some("dev"), "default");
    assert!(matches!(
        load_snapshot(&no_config, &target, NOW, &cancel),
        Err(SourceStatus::NoConfig(_))
    ));
    assert!(matches!(
        load_describe(&no_config, &target, DescribeKind::Pod, "api-1", &cancel),
        Err(SourceStatus::NoConfig(_))
    ));
    assert!(matches!(
        load_pod_logs(&no_config, &target, "api-1", None, 10, &cancel),
        Err(SourceStatus::NoConfig(_))
    ));
    assert_eq!(
        fake.calls("kubectl").len(),
        calls,
        "no kubeconfig: kubectl never runs"
    );
    let no_tool = DevToolsEnv {
        search_path: "/usr/bin:/bin".to_owned(),
        ..env
    };
    assert_eq!(
        load_contexts(&no_tool, &cancel),
        Err(SourceStatus::NoTool("kubectl".to_owned()))
    );
    fake.set_mode("docker", "unreachable").expect("docker mode");
    assert!(matches!(
        load_containers(&no_config, &cancel),
        Err(SourceStatus::Unreachable(_))
    ));
    assert_allowlisted(&fake, Tool::Kubectl, "kubectl");
}

#[test]
fn timeouts_and_cancel_kill_the_hanging_process_group() {
    let (_sandbox, fake, env) = setup();
    fake.set_mode("kubectl", "hang").expect("hang");
    let short = DevToolsEnv {
        timeout: Duration::from_millis(300),
        ..env.clone()
    };
    let target = KubeTarget::new(Some("dev"), "default");
    let started = Instant::now();
    let timed_out = load_snapshot(&short, &target, NOW, &CancelToken::default());
    assert!(
        matches!(timed_out, Err(SourceStatus::Unreachable(ref m)) if m.contains("did not answer")),
        "{timed_out:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    let pid = fake.hang_pid("kubectl");
    wait_until_blocking(Duration::from_secs(2), "timed-out kubectl is gone", || {
        pid.is_none_or(|pid| !is_process_alive(pid)) && !fake.script_running("kubectl")
    })
    .expect("killed");
    match std::fs::remove_file(fake.fixtures.join("kubectl.pid")) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => panic!("reset pid: {err}"),
    }

    let cancel = CancelToken::default();
    let canceller = cancel.clone();
    let started_fake = fake.clone();
    let watcher = thread::spawn(move || {
        wait_until_blocking(Duration::from_secs(3), "hang started", || {
            started_fake.hang_pid("kubectl").is_some()
        })
        .expect("started");
        canceller.cancel();
    });
    let started = Instant::now();
    let cancelled = load_snapshot(&env, &target, NOW, &cancel);
    watcher.join().expect("watcher");
    assert_eq!(cancelled, Err(SourceStatus::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(4));
    let pid = fake.hang_pid("kubectl").expect("second pid");
    wait_until_blocking(Duration::from_secs(2), "cancelled kubectl is gone", || {
        !is_process_alive(pid)
    })
    .expect("killed");
    assert_allowlisted(&fake, Tool::Kubectl, "kubectl");
}

#[test]
fn ports_and_docker_read_through_fakes_with_values_masked() {
    let (_sandbox, fake, env) = setup();
    let cancel = CancelToken::default();
    let ports = load_ports(&env, &cancel).expect("ports");
    let shown: Vec<(u16, bool)> = ports.iter().map(|p| (p.port, p.local_http())).collect();
    assert_eq!(shown, vec![(2222, false), (3000, true), (5432, true)]);
    let containers = load_containers(&env, &cancel).expect("containers");
    assert_eq!(containers[0].name, "db");
    let logs = load_container_logs(&env, "3f2a9c", 50, &cancel).expect("docker logs");
    assert!(logs.iter().all(|l| !l.contains(FAKE_SECRET)), "{logs:?}");
    let inspect = load_container_inspect(&env, "3f2a9c", &cancel).expect("inspect");
    assert!(inspect.contains("POSTGRES_PASSWORD=[REDACTED]") && !inspect.contains(FAKE_SECRET));
    assert!(load_container_logs(&env, "--rm", 5, &cancel).is_err());
    assert_eq!(assert_allowlisted(&fake, Tool::Docker, "docker"), 3);
    assert_eq!(assert_allowlisted(&fake, Tool::Lsof, "lsof"), 1);
}

fn runtime_paths(sandbox: &TestSandbox) -> RuntimePaths {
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
    .expect("bind");
    tokio::spawn(async move { server.run().await })
}

async fn running_pid(socket: &std::path::Path) -> u32 {
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "session pid",
        || {
            let socket = socket.to_path_buf();
            async move {
                let mut rpc = DaemonClient::connect(&socket).await.ok()?;
                let params = SessionListParams {
                    include_exited: false,
                };
                let list = rpc.session_list(&params).await.ok()?;
                list.sessions.into_iter().find_map(|s| match s.process {
                    ProcessState::Running { pid } => Some(pid),
                    _ => None,
                })
            }
        },
    )
    .await
    .expect("running")
}

async fn tree_with_child(env: &DevToolsEnv, roots: &[SessionRoot]) -> ResourceSnapshot {
    wait_until(
        Duration::from_secs(5),
        Duration::from_millis(50),
        "sleep child",
        || {
            let snapshot = load_resources(env, roots, &CancelToken::default());
            async move {
                let tree = snapshot.sessions.first()?;
                tree.processes
                    .iter()
                    .any(|(depth, p)| *depth == 1 && p.short_command() == "sleep")
                    .then_some(snapshot)
            }
        },
    )
    .await
    .expect("tree")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_process_trees_come_from_the_daemons_pids() {
    let (sandbox, _fake, env) = setup();
    let paths = runtime_paths(&sandbox);
    let task = start_daemon(&paths).await;
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect");
    let spawned = rpc
        .session_spawn(&SessionSpawnParams {
            command: vec!["/bin/sh".into(), "-c".into(), "/bin/sleep 30 & wait".into()],
            name: Some("tree".into()),
            cwd: Some(sandbox.root_dir().display().to_string()),
            ..SessionSpawnParams::default()
        })
        .await
        .expect("spawn");
    let pid = running_pid(&paths.socket_path).await;
    let roots = vec![SessionRoot {
        label: "tree".into(),
        session_id: spawned.session.id.as_str().to_owned(),
        pid,
    }];
    let found = tree_with_child(&env, &roots).await;
    assert_eq!(found.sessions[0].processes[0].1.pid, pid);
    assert!(found.ps_error.is_none());
    assert!(found.machine.disk_total.is_some());
    assert!(rpc.shutdown(true).await.expect("shutdown").shutting_down);
    drop(rpc);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("exit")
        .expect("join")
        .expect("clean");
}

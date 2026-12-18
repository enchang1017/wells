use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wells_app::layout_sync::{LayoutSync, SyncPoll};
use wells_app::{PaneId, SplitAxis, WorkspaceLayout};
use wells_core::{
    DaemonClient, DaemonServer, MockNotifier, NotificationConfig, Notifier, RuntimePaths,
    SHARED_LAYOUT_FILE, pid_path_for_socket,
};
use wells_protocol::{
    LayoutGetParams, LayoutGetResult, LayoutUpdateParams, LayoutUpdateResult, method,
};
use wells_test_harness::{TestSandbox, wait_until};

const RECONNECT: Duration = Duration::from_millis(50);
const SYNC_TIMEOUT: Duration = Duration::from_secs(10);

fn runtime_paths_for(sandbox: &TestSandbox) -> RuntimePaths {
    RuntimePaths {
        socket_path: sandbox.socket_path().to_path_buf(),
        pid_path: pid_path_for_socket(sandbox.socket_path()),
        state_dir: sandbox.state_dir().to_path_buf(),
        log_dir: sandbox.log_dir().to_path_buf(),
    }
}

type ServerTask = tokio::task::JoinHandle<Result<(), wells_core::CoreError>>;

async fn start_daemon(paths: &RuntimePaths) -> ServerTask {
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

async fn stop_daemon(paths: &RuntimePaths, task: ServerTask) {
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
    wait_until(
        Duration::from_secs(2),
        Duration::from_millis(10),
        "socket unlinked",
        || {
            let gone = fs::symlink_metadata(&paths.socket_path).is_err();
            async move { gone.then_some(()) }
        },
    )
    .await
    .expect("daemon files cleaned up");
}

async fn rpc_get(paths: &RuntimePaths) -> LayoutGetResult {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect");
    rpc.call(method::LAYOUT_GET, &LayoutGetParams {})
        .await
        .expect("layout.get")
}

async fn rpc_put(paths: &RuntimePaths, base_revision: u64, document: Value) -> u64 {
    let mut rpc = DaemonClient::connect(&paths.socket_path)
        .await
        .expect("connect");
    let result: LayoutUpdateResult = rpc
        .call(
            method::LAYOUT_UPDATE,
            &LayoutUpdateParams {
                base_revision,
                document,
            },
        )
        .await
        .expect("layout.update");
    result.revision
}

struct Client {
    sync: LayoutSync,
    layout: WorkspaceLayout,
    log: Vec<SyncPoll>,
}

impl Client {
    fn start(paths: &RuntimePaths, layout: WorkspaceLayout) -> Self {
        let sync = LayoutSync::start_with_interval(paths, RECONNECT).expect("start sync");
        let mut layout = layout;
        sync.adopt(&mut layout);
        Self {
            sync,
            layout,
            log: Vec::new(),
        }
    }

    fn pump(&mut self) {
        let poll = self.sync.poll(&mut self.layout);
        self.sync.publish(&self.layout);
        if poll != SyncPoll::default() {
            self.log.push(poll);
        }
    }

    fn titles(&self) -> Vec<String> {
        self.layout
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter())
            .filter_map(|tab| tab.title.clone())
            .collect()
    }

    fn has_title(&self, title: &str) -> bool {
        self.titles().iter().any(|t| t == title)
    }

    fn messages(&self) -> Vec<String> {
        self.log.iter().flat_map(|p| p.messages.clone()).collect()
    }
}

async fn pump_until(
    clients: &mut [&mut Client],
    description: &str,
    pred: impl Fn(&[&mut Client]) -> bool,
) {
    let deadline = Instant::now() + SYNC_TIMEOUT;
    loop {
        for client in clients.iter_mut() {
            client.pump();
        }
        if pred(clients) {
            return;
        }
        if Instant::now() > deadline {
            let titles: Vec<Vec<String>> = clients.iter().map(|c| c.titles()).collect();
            panic!("timed out waiting for {description}; titles = {titles:?}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn synced(clients: &[&mut Client]) -> bool {
    clients
        .iter()
        .all(|c| c.sync.is_connected() && c.sync.has_synced())
}

fn layout_with_session(session: &str) -> WorkspaceLayout {
    let mut layout = WorkspaceLayout::default();
    let pane = layout.focused_pane_id();
    layout.assign_session_to_pane(pane, Some(session.to_owned()));
    layout
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_clients_share_structure_keep_focus_local_and_merge_concurrent_edits() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let server = start_daemon(&paths).await;

    let mut a = Client::start(&paths, layout_with_session("s-seed"));
    pump_until(&mut [&mut a], "a seeds the daemon", |c| {
        synced(c) && c[0].sync.revision() == Some(1)
    })
    .await;
    let mut b = Client::start(&paths, WorkspaceLayout::default());
    pump_until(&mut [&mut a, &mut b], "b adopts a's layout", |c| {
        synced(c) && c[1].layout.find_pane_by_session("s-seed").is_some()
    })
    .await;

    let a_split = a.layout.split_focused(SplitAxis::Horizontal);
    a.layout.assign_session_to_pane(a_split, Some("s-a".into()));
    a.layout.new_tab(Some("from-a".into()));
    b.layout.new_tab(Some("from-b".into()));
    b.layout.select_tab(0);
    a.pump();
    b.pump();

    pump_until(&mut [&mut a, &mut b], "both edits on both clients", |c| {
        c.iter().all(|x| {
            x.has_title("from-a")
                && x.has_title("from-b")
                && x.layout.find_pane_by_session("s-a").is_some()
        })
    })
    .await;

    assert_eq!(a.layout.active_tab().title.as_deref(), Some("from-a"));
    assert_eq!(b.layout.active_tab_index(), 0, "b keeps its own active tab");
    let b_first_tab = &b.layout.tabs()[0];
    assert_ne!(
        b_first_tab.focused_pane, a_split,
        "a's focus on its new split does not move b's focus"
    );
    let all_panes = a.layout.all_pane_ids();
    let unique: std::collections::HashSet<PaneId> = all_panes.iter().copied().collect();
    assert_eq!(all_panes.len(), unique.len(), "no pane id collisions");

    let stored = rpc_get(&paths).await;
    let doc = stored.document.expect("document stored");
    assert_eq!(doc["schema_version"], json!(1));
    assert!(!doc.to_string().contains("focused_pane"));

    drop(a);
    drop(b);
    stop_daemon(&paths, server).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnected_client_reconnects_after_daemon_restart_and_merges_offline_work() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let server = start_daemon(&paths).await;

    let mut a = Client::start(&paths, layout_with_session("s-1"));
    let mut b = Client::start(&paths, WorkspaceLayout::default());
    pump_until(&mut [&mut a, &mut b], "initial sync", |c| {
        synced(c) && c[1].layout.find_pane_by_session("s-1").is_some()
    })
    .await;
    a.layout.new_tab(Some("before-restart".into()));
    pump_until(&mut [&mut a, &mut b], "pre-restart edit shared", |c| {
        c[1].has_title("before-restart")
    })
    .await;

    stop_daemon(&paths, server).await;
    pump_until(&mut [&mut a, &mut b], "both offline", |c| {
        c.iter().all(|x| !x.sync.is_connected())
    })
    .await;
    let persisted = paths.state_dir.join("layout").join(SHARED_LAYOUT_FILE);
    assert!(persisted.is_file(), "document persisted at {persisted:?}");

    let (offline_tab, offline_pane) = a.layout.new_tab(Some("offline-a".into()));
    a.layout
        .assign_session_to_pane(offline_pane, Some("s-offline".into()));
    a.layout.rename_tab(offline_tab, Some("offline-a".into()));
    a.pump();

    let server = start_daemon(&paths).await;
    let restarted = rpc_get(&paths).await;
    assert!(restarted.revision >= 2, "revision survives restart");
    assert!(
        restarted
            .document
            .as_ref()
            .is_some_and(|d| d.to_string().contains("before-restart")),
        "document survives restart"
    );

    pump_until(&mut [&mut b], "b reconnects", synced).await;
    b.layout.new_tab(Some("b-after-restart".into()));
    pump_until(
        &mut [&mut a, &mut b],
        "offline work merged everywhere",
        |c| {
            c.iter().all(|x| {
                x.sync.is_connected()
                    && x.has_title("offline-a")
                    && x.has_title("b-after-restart")
                    && x.has_title("before-restart")
                    && x.layout.find_pane_by_session("s-offline").is_some()
            })
        },
    )
    .await;

    drop(a);
    drop(b);
    stop_daemon(&paths, server).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_document_migrates_and_newer_schema_is_never_overwritten() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let paths = runtime_paths_for(&sandbox);
    let server = start_daemon(&paths).await;

    let legacy = json!({
        "tabs": [{
            "id": 3,
            "title": "legacy-tab",
            "root": { "kind": "leaf", "pane_id": 7, "session_id": "s-legacy" },
            "focused_pane": 7
        }],
        "active_tab": 0
    });
    let legacy_rev = rpc_put(&paths, 0, legacy).await;

    let mut client = Client::start(&paths, WorkspaceLayout::default());
    pump_until(&mut [&mut client], "legacy document migrated", |c| {
        c[0].has_title("legacy-tab") && c[0].layout.find_pane_by_session("s-legacy").is_some()
    })
    .await;
    client.layout.new_tab(Some("after-migration".into()));
    pump_until(&mut [&mut client], "upgraded document stored", |c| {
        c[0].sync.revision().is_some_and(|r| r > legacy_rev)
    })
    .await;
    let upgraded = rpc_get(&paths).await.document.expect("document");
    assert_eq!(upgraded["schema_version"], json!(1));
    assert!(upgraded.to_string().contains("s-legacy"));
    assert!(upgraded.to_string().contains("after-migration"));
    drop(client);

    let current = rpc_get(&paths).await.revision;
    let newer = json!({ "schema_version": 99, "spaces": [], "future": true });
    let newer_rev = rpc_put(&paths, current, newer.clone()).await;
    let mut old_client = Client::start(&paths, layout_with_session("s-old-client"));
    pump_until(&mut [&mut old_client], "newer schema detected", |c| {
        c[0].messages().iter().any(|m| m.contains("read-only"))
    })
    .await;
    old_client.layout.new_tab(Some("must-not-overwrite".into()));
    for _ in 0..20 {
        old_client.pump();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let after = rpc_get(&paths).await;
    assert_eq!(after.revision, newer_rev);
    assert_eq!(after.document, Some(newer));

    drop(old_client);
    stop_daemon(&paths, server).await;
    sandbox.assert_no_leaks().expect("no leaks");
}

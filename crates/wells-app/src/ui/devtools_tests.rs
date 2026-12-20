use std::collections::BTreeMap;
use std::time::Duration;

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::{RuntimePaths, pid_path_for_socket};
use wells_protocol::desktop::{DesktopCall, DesktopRunActionParams, DesktopSelection};
use wells_protocol::{
    AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo,
    SessionMeta,
};
use wells_test_harness::{FAKE_SECRET, FAKE_TOKEN, FakeDevTools, TestSandbox, wait_until_blocking};

use super::devtools_ui::{DevSection, Load};
use super::{HIT_TARGETS, WellsAppView};
use crate::devtools::{DevToolsEnv, SourceStatus, Tool, check_argv, load_config};

struct Fx {
    sandbox: TestSandbox,
    fake: FakeDevTools,
}

impl Fx {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let fake = FakeDevTools::create(sandbox.root_dir()).expect("fakes");
        Self { sandbox, fake }
    }

    fn env(&self) -> DevToolsEnv {
        DevToolsEnv {
            search_path: self.fake.search_path(),
            home: Some(self.fake.home.clone()),
            kubeconfig: Some(self.fake.kubeconfig.display().to_string()),
            timeout: Duration::from_secs(5),
            max_bytes: 1024 * 1024,
        }
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
        let paths = RuntimePaths {
            socket_path: self.sandbox.socket_path().to_path_buf(),
            pid_path: pid_path_for_socket(self.sandbox.socket_path()),
            state_dir: self.sandbox.state_dir().to_path_buf(),
            log_dir: self.sandbox.log_dir().to_path_buf(),
        };
        let layout_path = Some(self.sandbox.root_dir().join("layout.json"));
        let dir = self.sandbox.root_dir().join("layouts");
        let env = self.env();
        let log_dir = self.sandbox.log_dir().to_path_buf();
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let mut view = WellsAppView::new_for_ui_test(paths, layout_path, window, cx);
            view.enable_layout_profiles(Some(dir), cx);
            view.panels.devtools.env_override = Some(env);
            view.panels.devtools.log_dir = Some(log_dir);
            view
        });
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1400.0), px(900.0)));
        settle(vcx);
        (view, vcx)
    }

    fn config_file(&self) -> std::path::PathBuf {
        self.sandbox
            .state_dir()
            .join("config")
            .join("devtools.json")
    }

    fn assert_allowlisted(&self) {
        for (tool, name) in [
            (Tool::Kubectl, "kubectl"),
            (Tool::Docker, "docker"),
            (Tool::Lsof, "lsof"),
        ] {
            for argv in self.fake.calls(name) {
                check_argv(tool, &argv).unwrap_or_else(|e| panic!("{name} {argv:?}: {e}"));
            }
        }
    }
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn bounds(selector: &str) -> Option<Bounds<Pixels>> {
    HIT_TARGETS.with(|targets| targets.borrow().get(selector).copied())
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    settle(cx);
    let target = bounds(selector).unwrap_or_else(|| panic!("`{selector}` is not rendered"));
    cx.simulate_click(target.center(), gpui::Modifiers::none());
    settle(cx);
}

fn run(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    id: &str,
    params: &[(&str, &str)],
) -> Result<serde_json::Value, wells_protocol::JsonRpcError> {
    let call = DesktopCall::RunAction(DesktopRunActionParams {
        window: None,
        action_id: id.to_owned(),
        params: params
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    });
    let reply = view.update_in(cx, |v, window, cx| v.answer_desktop_call(&call, window, cx));
    settle(cx);
    reply
}

fn selection(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> DesktopSelection {
    view.update_in(cx, |v, window, _| v.desktop_selection(window))
}

fn kube_key(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> &'static str {
    view.read_with(cx, |v, _| v.kube_state_key())
}

type View = Entity<WellsAppView>;

fn act(view: &View, cx: &mut VisualTestContext, id: &str, params: &[(&str, &str)]) {
    run(view, cx, id, params).unwrap_or_else(|e| panic!("{id}: {e:?}"));
}

fn summary(view: &View, cx: &mut VisualTestContext) -> String {
    selection(view, cx).devtools.unwrap_or_default()
}

fn assert_nothing_ran_before_enabling(fx: &Fx, view: &View, cx: &mut VisualTestContext) {
    assert!(bounds("devtools-first-use-kubernetes").is_some());
    click(cx, "devtools-nav-local");
    assert!(bounds("devtools-first-use-docker").is_some());
    assert_eq!(
        fx.fake.calls("lsof").len(),
        1,
        "ports are local and read-only"
    );
    assert!(fx.fake.calls("kubectl").is_empty(), "kubectl never ran");
    assert!(fx.fake.calls("docker").is_empty(), "docker never ran");
    assert!(!fx.config_file().exists());
    assert!(summary(view, cx).contains("kubernetes=off docker=off"));
}

fn assert_enabled_cluster_view(fx: &Fx, view: &View, cx: &mut VisualTestContext) {
    let config = load_config(&fx.sandbox.state_dir().join("config")).config;
    assert!(config.kubernetes && !config.docker);
    assert_eq!(kube_key(view, cx), "ready");
    assert!(bounds("devtools-pod-logs-worker-1").is_some());
    let state = selection(view, cx);
    assert!(state.overlays.contains(&"devtools".to_owned()));
    let expected = "kubernetes=ready docker=off ports=ready context=dev namespace=default";
    assert!(state.devtools.unwrap().contains(expected));
    click(cx, "devtools-context-1");
    view.read_with(cx, |v, _| {
        assert_eq!(v.kube_target().context.as_deref(), Some("prod"));
    });
    let calls = fx.fake.calls("kubectl");
    assert!(calls.last().unwrap().contains(&"--context=prod".to_owned()));
    let mutating = ["use-context", "set-context", "apply", "delete"];
    assert!(
        calls
            .iter()
            .flatten()
            .all(|a| !mutating.contains(&a.as_str()))
    );
}

#[gpui::test]
fn cmd_shift_k_opens_a_read_only_page_that_runs_nothing_until_kubernetes_is_enabled(
    cx: &mut TestAppContext,
) {
    let fx = Fx::new();
    let (view, cx) = fx.open(cx);
    cx.simulate_keystrokes("cmd-shift-k");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.panels.devtools.open);
        assert_eq!(v.panels.devtools.section, DevSection::Kubernetes);
    });
    assert_nothing_ran_before_enabling(&fx, &view, cx);
    click(cx, "devtools-nav-kubernetes");
    click(cx, "devtools-enable-kubernetes");
    assert_enabled_cluster_view(&fx, &view, cx);
    fx.assert_allowlisted();
    cx.simulate_keystrokes("cmd-shift-k");
    settle(cx);
    view.read_with(cx, |v, _| assert!(!v.panels.devtools.open));
}

fn assert_describe_and_snapshot_redacted(view: &View, cx: &mut VisualTestContext) {
    act(
        view,
        cx,
        "devtools.describe",
        &[("kind", "pod"), ("name", "api-1")],
    );
    view.read_with(cx, |v, _| {
        let (title, load) = v.panels.devtools.detail.as_ref().expect("detail");
        assert_eq!(title, "kubectl describe pod api-1");
        let text = load.ready().expect("ready");
        assert!(
            !text.contains(FAKE_SECRET) && !text.contains("db.internal"),
            "{text}"
        );
        let snapshot = v.panels.devtools.snapshot.ready().expect("snapshot");
        assert_eq!(
            snapshot.secrets.as_ref().unwrap(),
            &vec!["db-creds", "tls-cert"]
        );
        let events = snapshot.events.as_ref().unwrap();
        assert!(events.iter().all(|e| !e.message.contains(FAKE_TOKEN)));
    });
    assert!(bounds("devtools-detail-text").is_some());
}

fn assert_pod_logs_follow_and_filter(view: &View, cx: &mut VisualTestContext) {
    let params = [("source", "pod"), ("name", "api-1"), ("follow", "true")];
    act(view, cx, "devtools.logs", &params);
    view.read_with(cx, |v, _| {
        let lines = v.panels.devtools.log_lines.ready().expect("lines");
        assert_eq!(lines.len(), 4);
        let leaked = lines
            .iter()
            .any(|l| l.contains(FAKE_SECRET) || l.contains(FAKE_TOKEN));
        assert!(!leaked, "{lines:?}");
        assert!(v.panels.devtools.follow);
    });
    click(cx, "devtools-log-filter");
    cx.simulate_keystrokes("r e a d y");
    settle(cx);
    view.read_with(cx, |v, _| assert_eq!(v.panels.devtools.filter, "ready"));
    assert!(bounds("devtools-log-lines").is_some());
    cx.simulate_keystrokes("escape");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.panels.devtools.open && !v.panels.devtools.filter_focused);
    });
    cx.simulate_keystrokes("escape");
    settle(cx);
    view.read_with(cx, |v, _| assert!(!v.panels.devtools.open));
}

#[gpui::test]
fn describe_logs_events_and_secrets_are_redacted_and_logs_can_be_followed_and_filtered(
    cx: &mut TestAppContext,
) {
    let fx = Fx::new();
    let (view, cx) = fx.open(cx);
    act(
        &view,
        cx,
        "devtools.enable_source",
        &[("source", "kubernetes")],
    );
    act(&view, cx, "devtools.open", &[("section", "kubernetes")]);
    assert_describe_and_snapshot_redacted(&view, cx);
    assert_pod_logs_follow_and_filter(&view, cx);
    let calls = fx.fake.calls("kubectl");
    let secret_values = calls
        .iter()
        .any(|a| a.contains(&"secrets".to_owned()) && !a.contains(&"--output=name".to_owned()));
    assert!(!secret_values, "secrets are only listed by name");
    fx.assert_allowlisted();
}

fn assert_rbac_and_disconnect(fx: &Fx, view: &View, cx: &mut VisualTestContext) {
    act(
        view,
        cx,
        "devtools.enable_source",
        &[("source", "kubernetes")],
    );
    act(view, cx, "devtools.open", &[]);
    view.read_with(cx, |v, _| {
        let pods = &v.panels.devtools.snapshot.ready().expect("snapshot").pods;
        assert!(matches!(pods, Err(SourceStatus::Denied(_))), "{pods:?}");
    });
    assert!(bounds("devtools-pods-status").is_some());
    fx.fake.set_mode("kubectl", "unreachable").expect("down");
    act(view, cx, "devtools.refresh", &[]);
    assert_eq!(kube_key(view, cx), "unreachable");
    assert!(bounds("devtools-kube-status").is_some());
    fx.fake.set_mode("kubectl", "ok").expect("up");
}

fn assert_cancel_and_stale_results(fx: &Fx, view: &View, cx: &mut VisualTestContext) {
    let before = fx.fake.calls("kubectl").len();
    view.update(cx, |v, cx| {
        v.load_kube_snapshot(cx);
        v.panels.devtools.cancel_all();
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.panels.devtools.snapshot,
            Load::Failed(SourceStatus::Cancelled)
        );
    });
    assert_eq!(
        fx.fake.calls("kubectl").len(),
        before,
        "cancelled before kubectl started"
    );
    view.update(cx, |v, cx| {
        v.select_kube(None, Some("web"), cx).expect("web");
        v.select_kube(None, Some("default"), cx).expect("default");
    });
    settle(cx);
    view.read_with(cx, |v, _| {
        let snapshot = v
            .panels
            .devtools
            .snapshot
            .ready()
            .expect("newest load wins");
        assert_eq!(snapshot.target.namespace, "default");
    });
    let web = "--namespace=web".to_owned();
    assert!(!fx.fake.calls("kubectl").iter().any(|a| a.contains(&web)));
    assert!(run(view, cx, "devtools.select", &[("context", "staging")]).is_err());
    assert!(run(view, cx, "devtools.select", &[("namespace", "Bad_NS")]).is_err());
}

fn with_env(view: &View, cx: &mut VisualTestContext, env: DevToolsEnv) -> &'static str {
    view.update(cx, |v, _| v.panels.devtools.env_override = Some(env));
    act(
        view,
        cx,
        "devtools.enable_source",
        &[("source", "kubernetes")],
    );
    kube_key(view, cx)
}

fn assert_missing_setup_and_timeouts(fx: &Fx, view: &View, cx: &mut VisualTestContext) {
    let calls = fx.fake.calls("kubectl").len();
    let missing = fx.fake.home.join("none.yaml").display().to_string();
    let no_config = DevToolsEnv {
        kubeconfig: Some(missing),
        ..fx.env()
    };
    assert_eq!(with_env(view, cx, no_config), "no_config");
    assert_eq!(
        fx.fake.calls("kubectl").len(),
        calls,
        "no kubeconfig: kubectl never ran"
    );
    let no_tool = DevToolsEnv {
        search_path: "/usr/bin:/bin".to_owned(),
        ..fx.env()
    };
    assert_eq!(with_env(view, cx, no_tool), "not_installed");
    fx.fake.set_mode("kubectl", "hang").expect("hang");
    let slow = DevToolsEnv {
        timeout: Duration::from_millis(300),
        ..fx.env()
    };
    assert_eq!(with_env(view, cx, slow), "unreachable");
    act(
        view,
        cx,
        "devtools.enable_source",
        &[("source", "kubernetes"), ("enabled", "false")],
    );
    assert!(summary(view, cx).contains("kubernetes=off"));
}

#[gpui::test]
fn rbac_disconnects_cancel_stale_loads_and_missing_setup_are_grey_states(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let forbidden = "Error from server (Forbidden): pods is forbidden: User \"dev\" cannot list resource \"pods\"";
    fx.fake
        .set_error("kubectl", "get_pods", forbidden)
        .expect("rbac");
    let (view, cx) = fx.open(cx);
    assert_rbac_and_disconnect(&fx, &view, cx);
    assert_cancel_and_stale_results(&fx, &view, cx);
    assert_missing_setup_and_timeouts(&fx, &view, cx);
    fx.assert_allowlisted();
}

fn running_session(pid: u32) -> SessionInfo {
    SessionInfo {
        id: SessionId::new("s-devtools"),
        address: None,
        name: Some("probe".to_owned()),
        labels: BTreeMap::new(),
        command: vec!["sh".to_owned()],
        cwd: "/tmp".to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1,
        process: ProcessState::Running { pid },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: 1,
            attention: None,
        },
        meta: SessionMeta::default(),
    }
}

fn wait_for_opens(fx: &Fx, count: usize) {
    wait_until_blocking(Duration::from_secs(3), "browser opened", || {
        fx.fake.calls("open").len() >= count
    })
    .expect("open");
}

fn assert_panel_ports_and_docker(fx: &Fx, view: &View, cx: &mut VisualTestContext) {
    act(view, cx, "panel.focus", &[("panel", "devtools")]);
    assert!(bounds("devtools-panel-open").is_some());
    click(cx, "devtools-panel-open");
    view.read_with(cx, |v, _| assert!(v.panels.devtools.open));
    act(view, cx, "devtools.open", &[("section", "local")]);
    click(cx, "devtools-port-open-3000");
    wait_for_opens(fx, 1);
    assert_eq!(
        fx.fake.calls("open"),
        vec![vec!["http://localhost:3000".to_owned()]]
    );
    let remote_port = run(view, cx, "devtools.open_link", &[("port", "2222")]);
    assert!(remote_port.is_err(), "not on localhost");
    act(view, cx, "devtools.enable_source", &[("source", "docker")]);
    click(cx, "devtools-container-inspect-3f2a9c");
    view.read_with(cx, |v, _| {
        let detail = v.panels.devtools.detail.as_ref().and_then(|d| d.1.ready());
        let text = detail.expect("inspect");
        assert!(text.contains("POSTGRES_PASSWORD=[REDACTED]") && !text.contains(FAKE_SECRET));
    });
}

fn assert_resources_and_wells_logs(view: &View, cx: &mut VisualTestContext) {
    let me = std::process::id();
    view.update(cx, |v, _| v.state.sessions.push(running_session(me)));
    act(view, cx, "devtools.open", &[("section", "resources")]);
    view.read_with(cx, |v, _| {
        let snapshot = v.panels.devtools.resources.ready().expect("resources");
        assert_eq!(snapshot.sessions[0].processes[0].1.pid, me);
        assert!(snapshot.machine.disk_total.is_some());
    });
    assert!(bounds("devtools-session-s-devtools").is_some());
    act(view, cx, "devtools.logs", &[("source", "wells")]);
    view.read_with(cx, |v, _| {
        let lines = v.panels.devtools.log_lines.ready().expect("lines");
        assert_eq!(lines[1], "auth token=[REDACTED]");
    });
}

fn assert_log_entries(fx: &Fx, view: &View, cx: &mut VisualTestContext, path: &str) {
    act(
        view,
        cx,
        "devtools.add_entry",
        &[("name", "api"), ("path", path)],
    );
    let link = [
        ("name", "traces"),
        ("url", "https://grafana.example.com/explore"),
    ];
    act(view, cx, "devtools.add_entry", &link);
    let plain = [("name", "plain"), ("url", "http://grafana.example.com")];
    assert!(run(view, cx, "devtools.add_entry", &plain).is_err());
    let both = [
        ("name", "both"),
        ("path", path),
        ("url", "https://x.example.com"),
    ];
    assert!(run(view, cx, "devtools.add_entry", &both).is_err());
    let file = [("source", "file"), ("name", "api"), ("filter", "password")];
    act(view, cx, "devtools.logs", &file);
    view.read_with(cx, |v, _| {
        let lines = v.panels.devtools.log_lines.ready().expect("lines");
        assert!(lines.iter().all(|l| !l.contains(FAKE_SECRET)));
        assert_eq!(v.panels.devtools.filter, "password");
    });
    click(cx, "devtools-link-traces");
    wait_for_opens(fx, 2);
    let last = fx.fake.calls("open").last().cloned().unwrap_or_default();
    assert_eq!(last, vec!["https://grafana.example.com/explore".to_owned()]);
    let saved = load_config(&fx.sandbox.state_dir().join("config")).config;
    assert_eq!(saved.log_files.len(), 1);
    assert!(!saved.kubernetes && saved.docker);
    act(view, cx, "devtools.remove_entry", &[("name", "traces")]);
    assert!(run(view, cx, "devtools.remove_entry", &[("name", "traces")]).is_err());
}

#[gpui::test]
fn local_ports_docker_resources_logs_entries_and_the_dock_panel(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let daemon_log = fx.sandbox.log_dir().join("daemon.log");
    std::fs::write(daemon_log, format!("daemon up\nauth token={FAKE_TOKEN}\n")).expect("log");
    let app_log = fx.sandbox.root_dir().join("api.log");
    std::fs::write(&app_log, format!("GET /\npassword={FAKE_SECRET}\n")).expect("app log");
    let (view, cx) = fx.open(cx);
    assert_panel_ports_and_docker(&fx, &view, cx);
    assert_resources_and_wells_logs(&view, cx);
    assert_log_entries(&fx, &view, cx, &app_log.display().to_string());
    assert!(fx.fake.calls("kubectl").is_empty());
    fx.assert_allowlisted();
}

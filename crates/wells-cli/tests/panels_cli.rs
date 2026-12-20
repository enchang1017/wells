use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use wells_app::AppState;
use wells_app::desktop_actions::prepare_action;
use wells_app::layout_profiles::PanelRegistry;
use wells_app::panels::{
    GIT_MAX_FILES, GitLoadOptions, GitPanelState, Inbox, InboxDraft, InboxKind, InboxTarget,
    InboxWriter, Located, OUTPUT_LINE_CHARS, OUTPUT_TAIL_LINES, OutputTarget, inbox_path,
    load_git_changes, load_inbox, locate_target, resolve_output_target, tail_lines,
};
use wells_app::remote::SessionKey;
use wells_core::desktop_control::{
    DesktopControlHub, DesktopControlServer, DesktopReply, DesktopRequest, DesktopServerInfo,
    WindowRegistration, desktop_socket_path,
};
use wells_core::{DaemonClient, now_epoch_ms};
use wells_protocol::desktop::{
    DesktopCall, DesktopRunActionParams, DesktopRunActionResult, DesktopSelection, DesktopSpaceRef,
    DesktopTabRef, desktop_error_code,
};
use wells_protocol::{JsonRpcError, SessionListParams, SessionReadParams};
use wells_test_harness::{GIT_REPO_ENV, TestSandbox, wait_until, write_script};

const WINDOW_ID: u64 = 7;
const REPO_FILES: usize = 3000;

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    for var in GIT_REPO_ENV {
        command.env_remove(var);
    }
    command.arg("-C").arg(dir);
    command
}

fn git(dir: &Path, args: &[&str]) {
    let output = git_command(dir)
        .args([
            "-c",
            "user.name=Wells Test",
            "-c",
            "user.email=test@example.com",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

fn large_repo(root: &Path) -> PathBuf {
    let repo = root.join("big-repo");
    fs::create_dir_all(repo.join("src")).expect("mkdir");
    git(&repo, &["init", "-q", "-b", "main"]);
    for i in 0..REPO_FILES {
        fs::write(repo.join("src").join(format!("f{i:05}.txt")), "v1\n").expect("file");
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "seed"]);
    for i in 0..REPO_FILES / 2 {
        fs::write(repo.join("src").join(format!("f{i:05}.txt")), "v2\n").expect("edit");
    }
    git(&repo, &["mv", "src/f02999.txt", "renamed.txt"]);
    fs::write(repo.join("untracked.txt"), "new\n").expect("untracked");
    repo
}

#[test]
fn git_changes_cap_a_large_repo_off_the_calling_thread() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let repo = large_repo(sandbox.root_dir());
    let (tx, rx) = mpsc::channel();
    let dir = repo.clone();
    let started = Instant::now();
    thread::spawn(move || {
        let _ = tx.send(load_git_changes(&dir, &GitLoadOptions::default()));
    });
    let mut frames = 0_u32;
    let state = loop {
        match rx.try_recv() {
            Ok(state) => break state,
            Err(mpsc::TryRecvError::Empty) => {
                frames += 1;
                thread::sleep(Duration::from_millis(1));
            }
            Err(err) => panic!("loader died: {err}"),
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "git never returned"
        );
    };
    assert!(frames > 0, "the caller kept running while git worked");
    let GitPanelState::Changes { changes, .. } = state else {
        panic!("expected changes, got {state:?}");
    };
    assert_eq!(changes.branch.as_deref(), Some("main"));
    assert_eq!(changes.files.len(), GIT_MAX_FILES);
    assert_eq!(
        changes.total,
        REPO_FILES / 2 + 2,
        "edits + rename + untracked"
    );
    assert_eq!(changes.hidden(), changes.total - GIT_MAX_FILES);
    assert!(changes.complete);

    let renamed = load_git_changes(
        &repo,
        &GitLoadOptions {
            max_files: REPO_FILES,
            ..GitLoadOptions::default()
        },
    );
    let GitPanelState::Changes { changes, .. } = renamed else {
        panic!("expected changes");
    };
    let rename = changes.files.iter().find(|f| f.code.starts_with('R'));
    assert_eq!(
        rename.map(|f| (f.path.as_str(), f.orig_path.as_deref())),
        Some(("renamed.txt", Some("src/f02999.txt")))
    );
    assert!(changes.files.iter().any(|f| f.is_untracked()));

    let slow_git = write_script(
        &sandbox.root_dir().join("slow-bin"),
        "git",
        "exec /bin/sleep 5",
    )
    .expect("slow git");
    let hurried = GitLoadOptions {
        program: slow_git,
        timeout: Duration::from_millis(200),
        ..GitLoadOptions::default()
    };
    let started = Instant::now();
    let state = load_git_changes(&repo, &hurried);
    assert!(matches!(state, GitPanelState::TimedOut { .. }), "{state:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn git_changes_handle_empty_missing_and_clean_folders() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let empty = sandbox.root_dir().join("empty");
    fs::create_dir_all(&empty).expect("mkdir");
    let options = GitLoadOptions::default();
    assert!(matches!(
        load_git_changes(&empty, &options),
        GitPanelState::NotRepo(_)
    ));
    assert!(matches!(
        load_git_changes(&sandbox.root_dir().join("missing"), &options),
        GitPanelState::Missing(_)
    ));
    let clean = sandbox.root_dir().join("clean");
    fs::create_dir_all(&clean).expect("mkdir");
    git(&clean, &["init", "-q", "-b", "trunk"]);
    let GitPanelState::Changes { changes, .. } = load_git_changes(&clean, &options) else {
        panic!("clean repo");
    };
    assert_eq!(changes.branch.as_deref(), Some("trunk"));
    assert_eq!((changes.total, changes.files.len()), (0, 0));
}

fn wells(sandbox: &TestSandbox, args: &[&str]) -> Output {
    sandbox.run_wells(wells_bin(), args).expect("run wells")
}

async fn local_state(sandbox: &TestSandbox) -> AppState {
    let mut client = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect daemon");
    let list = client
        .session_list(&SessionListParams {
            include_exited: true,
        })
        .await
        .expect("session list");
    AppState {
        sessions: list.sessions,
        ..AppState::default()
    }
}

#[tokio::test]
async fn exited_session_keeps_its_output_tail_then_becomes_unavailable() {
    let mut sandbox = TestSandbox::new().expect("sandbox");
    let start = wells(&sandbox, &["server", "start", "--json"]);
    assert!(start.status.success(), "{start:?}");
    let pid = serde_json::from_slice::<Value>(&start.stdout).expect("json")["pid"]
        .as_u64()
        .expect("pid");
    sandbox.track_pgid(pid as u32);
    let run = wells(
        &sandbox,
        &[
            "run",
            "--bg",
            "--name",
            "job",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            "i=0; while [ $i -lt 300 ]; do echo line-$i; i=$((i+1)); done; exit 3",
        ],
    );
    assert!(run.status.success(), "{run:?}");
    let id = serde_json::from_slice::<Value>(&run.stdout).expect("json")["session"]["id"]
        .as_str()
        .expect("id")
        .to_owned();

    let state = wait_until(
        Duration::from_secs(10),
        Duration::from_millis(50),
        "job to exit",
        || async {
            let state = local_state(&sandbox).await;
            let done = state
                .session_by_id(&id)
                .is_some_and(|s| s.process.is_exited());
            done.then_some(state)
        },
    )
    .await
    .expect("job exits");
    let pinned = SessionKey::local(id.as_str());
    let target = resolve_output_target(&state, Some(&pinned));
    assert!(
        matches!(target, OutputTarget::Local { exited: true, .. }),
        "{target:?}"
    );

    let mut client = DaemonClient::connect(sandbox.socket_path())
        .await
        .expect("connect");
    let read = client
        .session_read(&SessionReadParams {
            target: id.clone(),
            lines: Some(OUTPUT_TAIL_LINES),
            raw: false,
        })
        .await
        .expect("read");
    let tail = tail_lines(&read.content, OUTPUT_TAIL_LINES, OUTPUT_LINE_CHARS);
    assert!(tail.lines.len() <= OUTPUT_TAIL_LINES);
    assert_eq!(tail.lines.last().map(String::as_str), Some("line-299"));

    let inbox_target = InboxTarget::Session {
        id: id.clone(),
        machine: None,
    };
    let panels = PanelRegistry::with_builtins();
    assert_eq!(
        locate_target(&inbox_target, &state, &panels),
        Located::Session(pinned.clone())
    );
    let removed = wells(&sandbox, &["rm", "job"]);
    assert!(removed.status.success(), "{removed:?}");
    let state = local_state(&sandbox).await;
    let Located::Gone(message) = locate_target(&inbox_target, &state, &panels) else {
        panic!("removed session must not resolve");
    };
    assert!(message.contains("no longer available"), "{message}");
    assert_eq!(
        resolve_output_target(&state, Some(&pinned)),
        OutputTarget::Gone(id)
    );
    let stop = wells(&sandbox, &["server", "stop", "--json"]);
    assert!(stop.status.success(), "{stop:?}");
    sandbox.assert_no_leaks().expect("no leaked processes");
}

struct InboxWindow {
    inbox: Inbox,
    writer: InboxWriter,
}

impl InboxWindow {
    fn open(state_dir: &Path) -> Self {
        let path = inbox_path(state_dir);
        Self {
            inbox: load_inbox(&path).inbox,
            writer: InboxWriter::spawn(path),
        }
    }

    fn selection(&self) -> DesktopSelection {
        DesktopSelection {
            window: WINDOW_ID,
            surface: "terminal".to_owned(),
            surface_team: None,
            space: DesktopSpaceRef {
                id: "space-1".to_owned(),
                name: "All".to_owned(),
                index: 0,
                count: 1,
                machine: None,
            },
            tab: DesktopTabRef {
                id: 1,
                title: "Tab 1".to_owned(),
                index: 0,
                count: 1,
                pinned: false,
            },
            focused_pane: 1,
            pane_count: 1,
            zoomed: false,
            session: None,
            sidebar_visible: true,
            inspector_open: false,
            layout: Some("Default".to_owned()),
            inbox_unread: Some(self.inbox.unread_count()),
            devtools: None,
            git_branch: None,
            review: None,
            issue: None,
            overlays: Vec::new(),
            daemon_connected: false,
            machines: Vec::new(),
        }
    }

    fn run(&mut self, params: &DesktopRunActionParams) -> DesktopReply {
        let env = wells_app::desktop_actions::ActionEnvironment::default();
        let prepared = prepare_action(&params.action_id, &params.params, &env)?;
        match prepared.spec.id {
            "inbox.mark_all_read" => {
                self.inbox.mark_all_read();
            }
            "inbox.clear" => {
                self.inbox.clear();
            }
            other => return Err(JsonRpcError::invalid_request(format!("{other} not served"))),
        }
        self.writer
            .save(&self.inbox)
            .map_err(JsonRpcError::internal_error)?;
        self.writer.flush().map_err(JsonRpcError::internal_error)?;
        to_value(&DesktopRunActionResult {
            action_id: params.action_id.clone(),
            window: WINDOW_ID,
            status_banner: None,
            selection: self.selection(),
        })
    }

    fn answer(&mut self, call: &DesktopCall) -> DesktopReply {
        match call {
            DesktopCall::State => to_value(&self.selection()),
            DesktopCall::RunAction(params) => self.run(params),
            _ => Err(JsonRpcError::invalid_request("not supported by this test")),
        }
    }
}

fn to_value<T: serde::Serialize>(value: &T) -> DesktopReply {
    serde_json::to_value(value).map_err(|err| JsonRpcError::internal_error(err.to_string()))
}

struct InboxApp {
    _server: DesktopControlServer,
    _registration: WindowRegistration,
}

fn serve(receiver: Receiver<DesktopRequest>, state_dir: PathBuf) {
    thread::spawn(move || {
        let mut window = InboxWindow::open(&state_dir);
        while let Ok(request) = receiver.recv() {
            let reply = window.answer(&request.call);
            assert!(request.respond(reply), "CLI must wait for the reply");
        }
    });
}

fn start_app(sandbox: &TestSandbox) -> InboxApp {
    let hub = DesktopControlHub::default();
    let (registration, receiver) = hub.register(WINDOW_ID);
    serve(receiver, sandbox.state_dir().to_path_buf());
    let info = DesktopServerInfo {
        pid: std::process::id(),
        app_version: "test".to_owned(),
    };
    let path = desktop_socket_path(sandbox.socket_path(), std::process::id());
    let server =
        DesktopControlServer::start(path, hub, info, Duration::from_secs(5)).expect("server");
    InboxApp {
        _server: server,
        _registration: registration,
    }
}

fn seed_inbox(state_dir: &Path) {
    let mut inbox = Inbox::default();
    for (key, kind) in [("s1", InboxKind::NeedsYou), ("s2", InboxKind::Error)] {
        inbox.push(
            InboxDraft {
                kind,
                source: "agent".to_owned(),
                title: key.to_owned(),
                body: String::new(),
                target: InboxTarget::Session {
                    id: key.to_owned(),
                    machine: None,
                },
                dedupe_key: key.to_owned(),
            },
            now_epoch_ms(),
        );
    }
    let writer = InboxWriter::spawn(inbox_path(state_dir));
    writer.save(&inbox).expect("save");
    writer.flush().expect("flush");
}

fn unread(sandbox: &TestSandbox) -> Value {
    let output = wells(sandbox, &["desktop", "state", "--json"]);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice::<Value>(&output.stdout).expect("json")["inbox_unread"].clone()
}

#[test]
fn inbox_read_state_survives_a_restart_and_is_driven_by_the_cli() {
    let sandbox = TestSandbox::new().expect("sandbox");
    seed_inbox(sandbox.state_dir());
    {
        let _app = start_app(&sandbox);
        assert_eq!(unread(&sandbox), 2);
        let text = wells(&sandbox, &["desktop", "state"]);
        assert!(String::from_utf8_lossy(&text.stdout).contains("inbox      2 unread"));
        let output = wells(
            &sandbox,
            &["desktop", "run", "inbox.mark_all_read", "--json"],
        );
        assert!(output.status.success(), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).expect("json");
        assert_eq!(result["selection"]["inbox_unread"], 0);
        let bad = wells(&sandbox, &["desktop", "run", "panel.focus", "--json"]);
        assert_eq!(bad.status.code(), Some(1));
        let error: Value = serde_json::from_slice(&bad.stdout).expect("json");
        assert_eq!(
            error["error"]["code"],
            desktop_error_code::INVALID_ACTION_PARAMS
        );
    }
    let _restarted = start_app(&sandbox);
    assert_eq!(unread(&sandbox), 0, "read state persisted across restart");
    let reloaded = load_inbox(&inbox_path(sandbox.state_dir()));
    assert_eq!(reloaded.inbox.entries().len(), 2);
    assert!(reloaded.inbox.entries().iter().all(|e| e.read));
    let output = wells(&sandbox, &["desktop", "run", "inbox.clear"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        load_inbox(&inbox_path(sandbox.state_dir()))
            .inbox
            .entries()
            .is_empty()
    );
}

fn removes_repo_env(command: &Command) -> bool {
    GIT_REPO_ENV.iter().all(|var| {
        command
            .get_envs()
            .any(|(key, value)| key == *var && value.is_none())
    })
}

#[test]
fn git_helpers_never_inherit_the_hook_repository() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let dir = sandbox.root_dir();
    assert!(removes_repo_env(&git_command(dir)));
    assert!(removes_repo_env(&sandbox.git_command(dir).expect("git")));

    let decoy = sandbox.root_dir().join("decoy");
    fs::create_dir_all(&decoy).expect("decoy");
    git(&decoy, &["init", "-q", "-b", "decoy"]);
    fs::write(decoy.join("tracked.txt"), "x\n").expect("file");
    let empty = sandbox.root_dir().join("empty");
    fs::create_dir_all(&empty).expect("empty");
    let git_dir = decoy.join(".git").display().to_string();
    let options = GitLoadOptions {
        env: GIT_REPO_ENV
            .iter()
            .map(|var| (var.to_string(), git_dir.clone()))
            .collect(),
        ..GitLoadOptions::default()
    };
    let state = load_git_changes(&empty, &options);
    assert!(
        matches!(state, GitPanelState::NotRepo(_)),
        "GIT_DIR leaked into the panel: {state:?}"
    );
}

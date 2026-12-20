use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualContext, VisualTestContext, px, size};
use wells_core::persist::record_path;
use wells_core::provider_history::{Provider, index_path};
use wells_core::statefile::write_json_atomic;
use wells_core::{RuntimePaths, SessionRecord, pid_path_for_socket};
use wells_protocol::desktop::{DesktopCall, DesktopRunActionParams};
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId,
    SessionInfo, SessionMeta,
};
use wells_test_harness::{
    FixtureSession, TestSandbox, write_claude_session, write_codex_session, write_script,
};

use super::{HIT_TARGETS, WellsAppView};
use crate::state::HistoryTab;

const CLAUDE_ID: &str = "c-f59";
const CODEX_ID: &str = "0199a1b2-c3d4-4e5f-8a9b-0c1d2e3f4a5b";

struct Fx {
    sandbox: TestSandbox,
    project: PathBuf,
}

impl Fx {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let project = sandbox.root_dir().join("proj");
        std::fs::create_dir_all(&project).expect("project");
        let fx = Self { sandbox, project };
        let cwd = fx.cwd();
        let claude = FixtureSession {
            reply: "Use API key sk-ant-api03-abcdefghijklmnop1234 here",
            ..FixtureSession::new(CLAUDE_ID, &cwd, "Fix the login page")
        };
        write_claude_session(&fx.fixtures().join("claude"), &claude).expect("claude");
        let codex = FixtureSession::new(CODEX_ID, "/gone/folder", "Add retries");
        write_codex_session(&fx.fixtures().join("codex"), &codex).expect("codex");
        fx
    }

    fn cwd(&self) -> String {
        self.project.to_string_lossy().into_owned()
    }

    fn fixtures(&self) -> PathBuf {
        self.sandbox.state_dir().join("provider-fixtures")
    }

    fn search(&self) -> String {
        format!("{}:/usr/bin:/bin", self.sandbox.bin_dir().display())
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
        let (view, vcx) =
            cx.add_window_view(|window, cx| WellsAppView::new_for_ui_test(paths, None, window, cx));
        let handle = vcx.window_handle();
        vcx.simulate_window_resize(handle, size(px(1400.0), px(900.0)));
        let record = wells_record(&self.cwd());
        let path = record_path(self.sandbox.state_dir(), &record.id).expect("record path");
        write_json_atomic(&path, &record).expect("record");
        view.update(vcx, |v, _| {
            v.state.history.apply_loaded(vec![record], Vec::new());
            v.state.daemon_connected = true;
            v.closed_tabs.search_path_override = Some(self.search());
        });
        settle(vcx);
        (view, vcx)
    }
}

fn session_info(id: &str, cwd: &str, running: bool) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: Some(format!("{id}-work")),
        labels: BTreeMap::new(),
        command: vec!["claude".to_owned()],
        cwd: cwd.to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1,
        process: if running {
            ProcessState::Running { pid: 7 }
        } else {
            ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 2,
            }
        },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: 1,
            attention: None,
        },
        meta: SessionMeta {
            agent_kind: Some(AgentKind::Claude),
            agent_session_hash: Some(CLAUDE_ID.to_owned()),
            ..SessionMeta::default()
        },
    }
}

fn wells_record(cwd: &str) -> SessionRecord {
    SessionRecord::from_spawn(&session_info("w-1", cwd, false), 1)
}

fn ask_and_confirm(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    provider: &str,
    id: &str,
) {
    run(
        view,
        cx,
        "history.resume",
        &[("provider", provider), ("id", id)],
    )
    .expect("ask");
    view.read_with(cx, |v, _| {
        assert!(v.panels.provider_history.confirming.is_some());
        assert!(
            v.closed_tabs.sent_resumes.is_empty(),
            "nothing before Confirm"
        );
    });
    click(cx, "history-resume-confirm");
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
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

fn handles(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Vec<(String, Vec<String>)> {
    view.read_with(cx, |v, _| {
        v.visible_history_rows()
            .iter()
            .map(|row| {
                let badges = row.badges().into_iter().map(str::to_owned).collect();
                (row.handle(), badges)
            })
            .collect()
    })
}

fn notice(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| {
        v.panels.provider_history.notice.clone().unwrap_or_default()
    })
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

fn assert_cmd_y_keeps_the_sessions_tab(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, _| {
        v.state.history.close();
        v.state.history.tab = HistoryTab::Sessions;
    });
    cx.simulate_keystrokes("cmd-y");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.state.history.tab,
            HistoryTab::Sessions,
            "⌘Y keeps the last tab"
        );
        assert_eq!(
            v.state.history.filtered_sessions(&v.state.registry).len(),
            1
        );
    });
}

#[gpui::test]
fn cmd_y_reads_nothing_until_a_source_is_chosen_then_merges_one_row_per_conversation(
    cx: &mut TestAppContext,
) {
    let fx = Fx::new();
    let (view, cx) = fx.open(cx);
    cx.simulate_keystrokes("cmd-y");
    settle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.state.history.open);
        assert_eq!(v.state.history.tab, HistoryTab::All);
        assert!(v.panels.provider_history.show_prompt());
        assert!(v.panels.provider_history.index.entries.is_empty());
    });
    assert!(
        !index_path(fx.sandbox.state_dir()).exists(),
        "nothing imported yet"
    );
    assert!(bounds("history-import-codex").is_some());
    assert_eq!(
        handles(&view, cx),
        [(format!("claude:{CLAUDE_ID}"), vec!["Wells".to_owned()])]
    );

    click(cx, "history-import-claude");
    view.read_with(cx, |v, _| {
        let entries = &v.panels.provider_history.index.entries;
        assert_eq!(entries.len(), 1, "codex stays unread");
        assert_eq!(entries[0].provider, Provider::Claude);
        assert!(!v.panels.provider_history.show_prompt());
    });
    let both = vec!["Wells".to_owned(), "Claude Code".to_owned()];
    assert_eq!(handles(&view, cx), [(format!("claude:{CLAUDE_ID}"), both)]);
    assert!(bounds(&format!("hist-row-claude:{CLAUDE_ID}")).is_some());

    assert_cmd_y_keeps_the_sessions_tab(&view, cx);
}

fn assert_fake_resume(v: &WellsAppView, fake: &Path, cwd: &str) {
    let (pane, params) = &v.closed_tabs.sent_resumes[0];
    assert_eq!(
        params.command[0],
        fake.to_string_lossy(),
        "only the fake CLI"
    );
    assert_eq!(params.command[1..], ["--resume", CLAUDE_ID]);
    assert_eq!(params.cwd.as_deref(), Some(cwd));
    assert_eq!(params.team_id, None);
    assert!(!v.state.history.open);
    assert_eq!(
        v.state.layout.focused_pane_id(),
        *pane,
        "a new tab in the folder"
    );
}

#[gpui::test]
fn previews_are_read_only_and_redacted_and_resume_waits_for_confirm(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let fake = write_script(fx.sandbox.bin_dir(), "claude", "exec /bin/sleep 30").expect("fake");
    let (view, cx) = fx.open(cx);
    run(
        &view,
        cx,
        "history.import_enable",
        &[("provider", "claude")],
    )
    .expect("enable");
    let transcript = std::fs::read(view.read_with(cx, |v, _| {
        v.panels.provider_history.index.entries[0].path.clone()
    }))
    .expect("transcript");
    click(cx, &format!("hist-row-claude:{CLAUDE_ID}"));
    view.read_with(cx, |v, _| {
        let (_, preview) = v.panels.provider_history.preview.as_ref().expect("preview");
        let text: Vec<&str> = preview.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(text, ["Fix the login page", "Use API key [REDACTED] here"]);
    });
    let path = view.read_with(cx, |v, _| {
        v.panels.provider_history.index.entries[0].path.clone()
    });
    assert_eq!(
        std::fs::read(&path).expect("again"),
        transcript,
        "never modified"
    );

    click(cx, "history-resume");
    view.read_with(cx, |v, _| assert!(v.closed_tabs.sent_resumes.is_empty()));
    assert!(notice(&view, cx).contains("Confirm"));
    click(cx, "history-resume-confirm");
    view.read_with(cx, |v, _| assert_fake_resume(v, &fake, &fx.cwd()));
}

#[gpui::test]
fn running_copies_missing_folders_and_missing_clis_never_spawn(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let (view, cx) = fx.open(cx);
    run(&view, cx, "history.import_enable", &[("provider", "codex")]).expect("enable");
    ask_and_confirm(&view, cx, "codex", CODEX_ID);
    assert!(notice(&view, cx).contains("/gone/folder no longer exists"));
    ask_and_confirm(&view, cx, "claude", CLAUDE_ID);
    assert!(notice(&view, cx).contains("claude is not on the login PATH"));
    view.update(cx, |v, _| {
        v.state
            .apply_sessions(vec![session_info("w-live", &fx.cwd(), true)]);
    });
    ask_and_confirm(&view, cx, "claude", CLAUDE_ID);
    view.read_with(cx, |v, _| {
        assert!(v.closed_tabs.sent_resumes.is_empty());
        assert!(v.spawning_panes.is_empty());
        let banner = v.state.status_banner.clone().unwrap_or_default();
        assert!(banner.contains("already running"), "{banner}");
    });
}

#[gpui::test]
fn copy_forget_and_missing_files_are_explained(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let (view, cx) = fx.open(cx);
    run(&view, cx, "history.import_enable", &[("provider", "codex")]).expect("enable");
    run(&view, cx, "history.open", &[("query", "retries")]).expect("open");
    view.update(cx, |v, _| v.panels.provider_history.all_folders = true);
    settle(cx);
    click(cx, &format!("hist-row-codex:{CODEX_ID}"));
    click(cx, "history-copy-resume");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        copied.as_deref(),
        Some(format!("cd /gone/folder && codex resume {CODEX_ID}").as_str())
    );
    let path = view.read_with(cx, |v, _| {
        v.panels.provider_history.index.entries[0].path.clone()
    });
    std::fs::remove_file(&path).expect("rm");
    click(cx, &format!("hist-row-codex:{CODEX_ID}"));
    view.read_with(cx, |v, _| {
        let (_, preview) = v.panels.provider_history.preview.as_ref().expect("preview");
        assert!(preview.missing);
    });
    assert!(bounds("history-copy-resume").is_some());

    let bad = run(
        &view,
        cx,
        "history.import_enable",
        &[("provider", "gemini")],
    );
    assert!(bad.is_err());
    run(&view, cx, "history.forget", &[]).expect("forget");
    assert!(!index_path(fx.sandbox.state_dir()).exists());
    view.read_with(cx, |v, _| {
        assert!(v.panels.provider_history.index.entries.is_empty());
        assert!(v.panels.provider_history.show_prompt());
    });
    assert!(
        Path::new(&path).parent().is_some_and(Path::is_dir),
        "provider dirs untouched"
    );
}

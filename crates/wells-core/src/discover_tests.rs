use std::collections::BTreeMap;

use serde_json::json;
use wells_protocol::{
    AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionMeta,
};

use super::*;

fn status(protocol: &str, binary: &str) -> ServerStatusResult {
    ServerStatusResult {
        protocol_version: protocol.into(),
        server_version: binary.into(),
        binary_version: binary.into(),
        pid: 42,
        uptime_ms: 1_000,
        session_count: 2,
        running_session_count: 1,
        socket_path: "/tmp/w-x/daemon.sock".into(),
    }
}

fn session(id: &str, state: AgentState, process: ProcessState, owner: Option<&str>) -> SessionInfo {
    let mut labels = BTreeMap::new();
    if let Some(owner) = owner {
        labels.insert(OWNER_LABEL.to_owned(), owner.to_owned());
    }
    SessionInfo {
        id: SessionId::new(id),
        address: Some("t3".into()),
        name: Some("fix-login".into()),
        labels,
        command: vec!["claude".into()],
        cwd: "/work/wt".into(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1,
        process,
        status: AgentStatus {
            state,
            app: None,
            message: None,
            updated_at_ms: 1,
            attention: None,
        },
        meta: SessionMeta::default(),
    }
}

fn agents() -> Vec<DiscoverAgent> {
    vec![
        DiscoverAgent {
            kind: "claude".into(),
            binary: "claude".into(),
            on_path: true,
        },
        DiscoverAgent {
            kind: "shell".into(),
            binary: "/bin/zsh".into(),
            on_path: true,
        },
        DiscoverAgent {
            kind: "codex".into(),
            binary: "codex".into(),
            on_path: false,
        },
    ]
}

fn input(
    status: Result<ServerStatusResult, String>,
    env_session_id: Option<&str>,
) -> DiscoverInput {
    DiscoverInput {
        cli_path: "/Users/me/.local/bin/wells".into(),
        cli_version: "0.4.4".into(),
        socket: "/tmp/w-x/daemon.sock".into(),
        state_dir: "/tmp/w-x/state".into(),
        status,
        sessions: vec![
            session(
                "s-1",
                AgentState::Working,
                ProcessState::Running { pid: 7 },
                Some("collab:friday"),
            ),
            session(
                "s-2",
                AgentState::Done,
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: 2,
                },
                None,
            ),
        ],
        env_session_id: env_session_id.map(str::to_owned),
        agents: agents(),
    }
}

#[test]
fn running_compatible_daemon_outside_wells_matches_frozen_json() {
    let report = assemble_discover_report(input(Ok(status(PROTOCOL_VERSION, "0.4.4")), None));
    let expected = json!({
        "cli": {"path": "/Users/me/.local/bin/wells", "version": "0.4.4"},
        "protocol_version": PROTOCOL_VERSION,
        "daemon": {
            "running": true,
            "socket": "/tmp/w-x/daemon.sock",
            "version": "0.4.4",
            "protocol_version": PROTOCOL_VERSION,
            "compatible": true
        },
        "state_dir": "/tmp/w-x/state",
        "caller": {"in_wells_session": false},
        "agents": [
            {"kind": "claude", "binary": "claude", "on_path": true},
            {"kind": "codex", "binary": "codex", "on_path": false}
        ],
        "sessions": [
            {"id": "s-1", "address": "t3", "name": "fix-login", "state": "working", "owner": "collab:friday"},
            {"id": "s-2", "address": "t3", "name": "fix-login", "state": "exited"}
        ]
    });
    assert_eq!(serde_json::to_value(&report).unwrap(), expected);
    let decoded: DiscoverReport = serde_json::from_value(expected).unwrap();
    assert_eq!(decoded, report);
}

#[test]
fn stopped_daemon_reports_hint_and_no_sessions() {
    let report = assemble_discover_report(input(Err("connection refused".into()), None));
    assert_eq!(
        serde_json::to_value(&report.daemon).unwrap(),
        json!({"running": false, "socket": "/tmp/w-x/daemon.sock", "hint": "connection refused"})
    );
    assert!(report.sessions.is_empty());
}

#[test]
fn stopped_daemon_with_blank_reason_omits_hint() {
    let report = assemble_discover_report(input(Err("  ".into()), None));
    assert_eq!(report.daemon.hint, None);
}

#[test]
fn binary_mismatch_is_compatible_with_hint() {
    let report = assemble_discover_report(input(Ok(status(PROTOCOL_VERSION, "0.4.3")), None));
    assert_eq!(report.daemon.compatible, Some(true));
    assert_eq!(report.daemon.version.as_deref(), Some("0.4.3"));
    assert!(
        report
            .daemon
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("0.4.3"))
    );
}

#[test]
fn protocol_mismatch_is_incompatible_with_hint() {
    let report = assemble_discover_report(input(Ok(status("9.9.9", "0.4.4")), None));
    assert_eq!(report.daemon.compatible, Some(false));
    assert_eq!(report.daemon.protocol_version.as_deref(), Some("9.9.9"));
    assert!(report.daemon.hint.is_some());
}

#[test]
fn caller_inside_wells_session_is_reported() {
    let report =
        assemble_discover_report(input(Ok(status(PROTOCOL_VERSION, "0.4.4")), Some("s-1")));
    assert_eq!(
        report.caller,
        DiscoverCaller {
            in_wells_session: true,
            session_id: Some("s-1".into())
        }
    );
}

#[test]
fn blank_session_env_counts_as_outside() {
    let report = assemble_discover_report(input(Ok(status(PROTOCOL_VERSION, "0.4.4")), Some(" ")));
    assert!(!report.caller.in_wells_session);
    assert_eq!(report.caller.session_id, None);
}

#[test]
fn shell_agent_is_never_listed() {
    let report = assemble_discover_report(input(Err(String::new()), None));
    assert!(report.agents.iter().all(|a| a.kind != "shell"));
    assert_eq!(report.agents.len(), 2);
}

#[test]
fn blocked_state_uses_protocol_word() {
    let mut data = input(Ok(status(PROTOCOL_VERSION, "0.4.4")), None);
    data.sessions = vec![session(
        "s-3",
        AgentState::Blocked,
        ProcessState::Running { pid: 9 },
        None,
    )];
    let report = assemble_discover_report(data);
    assert_eq!(report.sessions[0].state, "blocked");
}

#[test]
fn registry_agents_check_the_given_path_only() {
    let registry = AgentRegistry::builtin();
    let none = registry_agents(&registry, Some("/nonexistent-wells-bin"));
    assert!(none.iter().any(|a| a.kind == "claude" && !a.on_path));
    assert!(none.iter().any(|a| a.kind == "codex" && !a.on_path));
    let report = assemble_discover_report(DiscoverInput {
        agents: none,
        ..input(Err("down".into()), None)
    });
    assert!(report.agents.iter().all(|a| a.kind != "shell"));
}

#[tokio::test]
async fn an_unreachable_socket_becomes_a_reason_instead_of_an_error() {
    let socket = Path::new("/tmp/wells-discover-test-no-such-dir/d.sock");
    let view = query_daemon(socket).await;
    let reason = view.status.expect_err("no daemon");
    assert!(reason.contains("not running"), "{reason}");
    assert!(view.sessions.is_empty());
    assert_eq!(view.list_error, None);
    assert!(!socket.parent().expect("parent").exists());
}

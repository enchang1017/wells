use std::path::PathBuf;
use std::process::ExitCode;

use wells_core::{
    AgentRegistry, AuditEntry, AuditKind, RuntimePaths, SessionRecord, resolve_record,
    scan_records, sessions_dir,
};
use wells_protocol::{AgentStatus, ProcessState, SessionMeta, TeamRole};

pub fn handle_logs(socket_override: Option<PathBuf>, target: String, as_json: bool) -> ExitCode {
    let paths = match RuntimePaths::resolve(socket_override.as_deref()) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let scan = match scan_records(&paths.state_dir) {
        Ok(scan) => scan,
        Err(err) => {
            eprintln!("error: failed to read session records: {err}");
            return ExitCode::FAILURE;
        }
    };
    for (path, reason) in &scan.invalid {
        eprintln!("warning: skipping unreadable session record {path:?}: {reason}");
    }

    let record = match resolve_record(&scan.records, &target) {
        Ok(record) => record,
        Err(err) => {
            eprintln!(
                "error: {} (searched {})",
                err.message,
                sessions_dir(&paths.state_dir).display()
            );
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(record).expect("session record JSON serialization")
        );
    } else {
        print!("{}", format_record_human(record));
    }
    ExitCode::SUCCESS
}

pub(crate) fn format_record_human(record: &SessionRecord) -> String {
    let label = match &record.name {
        Some(name) => format!("{} ({name})", record.id),
        None => record.id.to_string(),
    };
    let mut lines = vec![format!("Session:  {label}")];
    if let Some(ref addr) = record.address {
        lines.push(format!("Address:  {addr}"));
    }
    if !record.labels.is_empty() {
        let formatted = record
            .labels
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Labels:   {formatted}"));
    }
    if let Some(ref kind) = record.meta.agent_kind {
        let registry = AgentRegistry::load_default();
        let agent_line = match registry.get(kind) {
            Some(adapter) => format!(
                "{} {} ({})",
                adapter.icon_glyph,
                adapter.display_name,
                kind.as_str()
            ),
            None => kind.to_string(),
        };
        lines.push(format!("Agent:    {agent_line}"));
    }
    if let Some(team_line) = format_team_line(&record.meta) {
        lines.push(format!("Team:     {team_line}"));
    }
    if let Some(ref parent) = record.meta.parent_session_id {
        lines.push(format!("Parent:   {parent}"));
    }
    if let Some(ref task) = record.meta.task_summary {
        lines.push(format!("Task:     {task}"));
    }
    if let Some(ref wt) = record.meta.worktree_path {
        lines.push(format!("Worktree: {wt}"));
    }
    if let Some(ref hash) = record.meta.agent_session_hash {
        lines.push(format!("Hash:     {hash}"));
    }
    if let Some(ref resume_cmd) = record.last_resume_command {
        lines.push(format!("Resume:   {}", shell_join(resume_cmd)));
    } else if record.meta.agent_session_hash.is_some() {
        let registry = AgentRegistry::load_default();
        let resume_cmd = registry.build_resume_command(record);
        lines.push(format!("Resume:   {}", shell_join(&resume_cmd)));
    }
    lines.extend([
        format!("Command:  {}", shell_join(&record.command)),
        format!("Cwd:      {}", record.cwd),
        format!("Created:  {}", format_timestamp_utc(record.created_at_ms)),
        format!("Process:  {}", format_process(&record.process)),
        format!("Status:   {}", format_status(&record.status)),
    ]);
    if let Some(removed_at_ms) = record.removed_at_ms {
        lines.push(format!("Removed:  {}", format_timestamp_utc(removed_at_ms)));
    }
    lines.push("Events:".to_owned());
    if record.dropped_events > 0 {
        lines.push(format!(
            "  ({} older events omitted)",
            record.dropped_events
        ));
    }
    lines.extend(record.events.iter().map(format_entry));
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn format_team_line(meta: &SessionMeta) -> Option<String> {
    let team_label = match (&meta.team_name, &meta.team_id) {
        (Some(name), Some(id)) if name != id => Some(format!("{name} ({id})")),
        (Some(name), _) => Some(name.clone()),
        (None, Some(id)) => Some(id.clone()),
        (None, None) => None,
    };
    let role_badge = match meta.role {
        TeamRole::Solo => None,
        TeamRole::Lead => Some("LEAD"),
        TeamRole::Worker => Some("WORKER"),
    };
    match (role_badge, team_label) {
        (Some(role), Some(team)) => Some(format!("{role} · {team}")),
        (Some(role), None) => Some(role.to_owned()),
        (None, Some(team)) => Some(team),
        (None, None) => None,
    }
}

fn format_meta_detail(meta: &SessionMeta) -> String {
    let mut parts = Vec::new();
    if let Some(ref kind) = meta.agent_kind {
        parts.push(format!("agent={kind}"));
    }
    if !meta.role.is_solo() {
        parts.push(format!("role={}", meta.role));
    }
    if let Some(ref team) = meta.team_name.as_ref().or(meta.team_id.as_ref()) {
        parts.push(format!("team={team}"));
    }
    if let Some(ref hash) = meta.agent_session_hash {
        parts.push(format!("hash={hash}"));
    }
    if let Some(ref task) = meta.task_summary {
        parts.push(format!("task={task:?}"));
    }
    parts.join(" ")
}

fn format_entry(entry: &AuditEntry) -> String {
    let detail = match &entry.kind {
        AuditKind::Spawned { pid: Some(pid) } => format!("pid {pid}"),
        AuditKind::Spawned { pid: None } | AuditKind::Removed => String::new(),
        AuditKind::StatusChanged {
            from,
            to,
            app,
            message,
        } => {
            let mut parts = vec![format!("{from} -> {to}")];
            if let Some(app) = app {
                parts.push(format!("app={app}"));
            }
            if let Some(message) = message {
                parts.push(format!("message={message:?}"));
            }
            parts.join(" ")
        }
        AuditKind::MetaUpdated { meta } => format_meta_detail(meta),
        AuditKind::Exited { exit_code, signal } => format_exit(*exit_code, signal.as_deref()),
        AuditKind::Lost { reason } => reason.clone(),
    };
    let line = format!(
        "  {}  {:<14}  {detail}",
        format_timestamp_utc(entry.timestamp_ms),
        entry.kind.name()
    );
    line.trim_end().to_owned()
}

fn format_process(process: &ProcessState) -> String {
    match process {
        ProcessState::Starting => "starting".to_owned(),
        ProcessState::Running { pid } => format!("running (pid {pid})"),
        ProcessState::Exited {
            exit_code,
            signal,
            exited_at_ms,
        } => format!(
            "exited, {} at {}",
            format_exit(*exit_code, signal.as_deref()),
            format_timestamp_utc(*exited_at_ms)
        ),
    }
}

fn format_exit(exit_code: Option<i32>, signal: Option<&str>) -> String {
    match (exit_code, signal) {
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(sig)) => format!("signal {sig}"),
        (None, None) => "outcome unknown".to_owned(),
    }
}

fn format_status(status: &AgentStatus) -> String {
    let mut parts = vec![status.state.to_string()];
    if let Some(app) = &status.app {
        parts.push(format!("app={app}"));
    }
    if let Some(message) = &status.message {
        parts.push(format!("message={message:?}"));
    }
    parts.join(" ")
}

fn shell_join(command: &[String]) -> String {
    command
        .iter()
        .map(|arg| {
            let plain = !arg.is_empty()
                && arg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c));
            if plain {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn format_timestamp_utc(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use wells_protocol::{AgentState, SessionId};

    use super::*;

    #[test]
    fn formats_utc_timestamps_including_leap_days() {
        assert_eq!(format_timestamp_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format_timestamp_utc(951_782_400_000),
            "2000-02-29T00:00:00.000Z"
        );
        assert_eq!(
            format_timestamp_utc(1_796_904_245_123),
            "2026-12-10T12:04:05.123Z"
        );
        assert_eq!(
            format_timestamp_utc(4_102_444_799_999),
            "2099-12-31T23:59:59.999Z"
        );
    }

    #[test]
    fn shell_join_quotes_only_when_needed() {
        let cmd: Vec<String> = ["/bin/sh", "-c", "echo 'hi' && exit 3", ""]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            shell_join(&cmd),
            r#"/bin/sh -c 'echo '\''hi'\'' && exit 3' ''"#
        );
    }

    fn record() -> SessionRecord {
        SessionRecord {
            schema_version: 1,
            id: SessionId::new("abcd1234"),
            address: None,
            name: Some("worker".into()),
            labels: std::collections::BTreeMap::new(),
            command: vec!["/bin/sh".into(), "-c".into(), "exit 3".into()],
            cwd: "/tmp/w".into(),
            daemon_pid: None,
            created_at_ms: 1_000,
            process: ProcessState::Exited {
                exit_code: Some(3),
                signal: None,
                exited_at_ms: 4_000,
            },
            status: AgentStatus {
                state: AgentState::Blocked,
                app: Some("claude".into()),
                message: Some("Approve?".into()),
                updated_at_ms: 3_000,
                attention: None,
            },
            meta: SessionMeta::default(),
            last_resume_command: None,
            removed_at_ms: Some(5_000),
            auto_title: None,
            events: vec![
                AuditEntry {
                    timestamp_ms: 1_000,
                    kind: AuditKind::Spawned { pid: Some(42) },
                },
                AuditEntry {
                    timestamp_ms: 3_000,
                    kind: AuditKind::StatusChanged {
                        from: AgentState::Idle,
                        to: AgentState::Blocked,
                        app: Some("claude".into()),
                        message: Some("Approve?".into()),
                    },
                },
                AuditEntry {
                    timestamp_ms: 4_000,
                    kind: AuditKind::Exited {
                        exit_code: Some(3),
                        signal: None,
                    },
                },
                AuditEntry {
                    timestamp_ms: 5_000,
                    kind: AuditKind::Removed,
                },
            ],
            dropped_events: 0,
        }
    }

    #[test]
    fn human_output_lists_metadata_and_chronological_events() {
        let expected = "\
Session:  abcd1234 (worker)
Command:  /bin/sh -c 'exit 3'
Cwd:      /tmp/w
Created:  1970-01-01T00:00:01.000Z
Process:  exited, exit code 3 at 1970-01-01T00:00:04.000Z
Status:   blocked app=claude message=\"Approve?\"
Removed:  1970-01-01T00:00:05.000Z
Events:
  1970-01-01T00:00:01.000Z  spawned         pid 42
  1970-01-01T00:00:03.000Z  status_changed  idle -> blocked app=claude message=\"Approve?\"
  1970-01-01T00:00:04.000Z  exited          exit code 3
  1970-01-01T00:00:05.000Z  removed
";
        assert_eq!(format_record_human(&record()), expected);
    }

    #[test]
    fn human_output_reports_dropped_events_and_unknown_outcomes() {
        let lost = SessionRecord {
            name: None,
            removed_at_ms: None,
            auto_title: None,
            dropped_events: 7,
            process: ProcessState::Exited {
                exit_code: None,
                signal: None,
                exited_at_ms: 9_000,
            },
            events: vec![AuditEntry {
                timestamp_ms: 9_000,
                kind: AuditKind::Lost {
                    reason: "daemon restarted".into(),
                },
            }],
            ..record()
        };
        let out = format_record_human(&lost);
        assert!(out.starts_with("Session:  abcd1234\n"));
        assert!(out.contains("Process:  exited, outcome unknown at 1970-01-01T00:00:09.000Z\n"));
        assert!(!out.contains("Removed:"));
        assert!(out.contains("  (7 older events omitted)\n"));
        assert!(out.contains("lost            daemon restarted\n"));
        assert_eq!(format_exit(None, Some("SIGKILL")), "signal SIGKILL");
    }

    #[test]
    fn human_output_displays_agent_team_parent_hash_and_resume_when_present() {
        use wells_protocol::AgentKind;

        let mut enriched = record();
        enriched.schema_version = 2;
        enriched.command = vec!["claude".into(), "--print".into()];
        enriched.meta = SessionMeta {
            agent_kind: Some(AgentKind::Claude),
            team_id: Some("team-1".into()),
            team_name: Some("Backend".into()),
            role: TeamRole::Worker,
            parent_session_id: Some(SessionId::new("lead0001")),
            agent_session_hash: Some("sess_abcdef01".into()),
            task_summary: Some("Implement F15".into()),
            foreground_agent: None,
            worktree_path: Some("/tmp/repo/.worktrees/f15".into()),
        };
        enriched.last_resume_command = Some(vec![
            "claude".into(),
            "--resume".into(),
            "sess_abcdef01".into(),
        ]);
        enriched.events.push(AuditEntry {
            timestamp_ms: 3_500,
            kind: AuditKind::MetaUpdated {
                meta: enriched.meta.clone(),
            },
        });

        let out = format_record_human(&enriched);
        assert!(out.contains("Agent:    ✦ Claude Code (claude)\n"), "{out}");
        assert!(
            out.contains("Team:     WORKER · Backend (team-1)\n"),
            "{out}"
        );
        assert!(out.contains("Parent:   lead0001\n"), "{out}");
        assert!(out.contains("Task:     Implement F15\n"), "{out}");
        assert!(
            out.contains("Worktree: /tmp/repo/.worktrees/f15\n"),
            "{out}"
        );
        assert!(out.contains("Hash:     sess_abcdef01\n"), "{out}");
        assert!(
            out.contains("Resume:   claude --resume sess_abcdef01\n"),
            "{out}"
        );
        assert!(
            out.contains(
                "meta_updated    agent=claude role=worker team=Backend hash=sess_abcdef01"
            ),
            "{out}"
        );
    }

    #[test]
    fn human_output_displays_address_and_labels_when_present() {
        let mut r = record();
        r.address = Some("t7".into());
        r.labels = std::collections::BTreeMap::from([
            ("env".into(), "prod".into()),
            ("role".into(), "worker".into()),
        ]);
        let out = format_record_human(&r);
        assert!(out.contains("Address:  t7\n"), "{out}");
        assert!(out.contains("Labels:   env=prod, role=worker\n"), "{out}");
    }
}

use std::path::PathBuf;
use std::process::ExitCode;

use wells_core::{
    AuditEntry, AuditKind, RuntimePaths, SessionRecord, resolve_record, scan_records, sessions_dir,
};
use wells_protocol::{AgentStatus, ProcessState};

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
    let mut lines = vec![
        format!("Session:  {label}"),
        format!("Command:  {}", shell_join(&record.command)),
        format!("Cwd:      {}", record.cwd),
        format!("Created:  {}", format_timestamp_utc(record.created_at_ms)),
        format!("Process:  {}", format_process(&record.process)),
        format!("Status:   {}", format_status(&record.status)),
    ];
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
            name: Some("worker".into()),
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
            },
            removed_at_ms: Some(5_000),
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
}

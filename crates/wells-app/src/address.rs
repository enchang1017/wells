//! Session address (`t1`, `local:t2`, `<machine>:t3`) parsing and jump resolution.

use std::cmp::Ordering;

use wells_protocol::SessionInfo;

use crate::layout::{PaneId, WorkspaceLayout};

/// Validates a short session address (`t1`, `t2`, `t42`, ...; strictly positive integer, no leading zero).
pub fn is_valid_short_address(token: &str) -> bool {
    let Some(digits) = token.strip_prefix('t') else {
        return false;
    };
    let bytes = digits.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' {
        return false;
    }
    bytes.iter().all(u8::is_ascii_digit) && digits.parse::<u64>().is_ok()
}

/// Validates a machine prefix before `:` in `<machine>:t<n>` tokens.
fn is_valid_machine_prefix(prefix: &str) -> bool {
    if prefix.is_empty() || prefix.len() > 64 {
        return false;
    }
    let bytes = prefix.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return false;
    }
    // Reject purely numeric prefixes (e.g. `12:t1`) and common URI schemes.
    if bytes.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let lower = prefix.to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "http" | "https" | "ftp" | "ftps" | "file" | "ssh" | "ws" | "wss" | "mailto" | "data"
    )
}

/// Parses a candidate token into `(machine_prefix, short_address)` for `t<n>` or `<machine>:t<n>`.
///
/// Strictly rejects non-addresses such as `test1`, `utf8`, `t0`, `t01`, `0xt1`, `a_t1`,
/// `http://host/t1`, or `src/t1.rs:10`.
pub fn parse_session_address_token(candidate: &str) -> Option<(Option<&str>, &str)> {
    if candidate.is_empty() || candidate.contains('/') || candidate.contains("://") {
        return None;
    }
    if let Some((machine, addr)) = candidate.split_once(':') {
        if addr.contains(':') {
            return None;
        }
        if is_valid_machine_prefix(machine) && is_valid_short_address(addr) {
            return Some((Some(machine), addr));
        }
        return None;
    }
    if is_valid_short_address(candidate) {
        Some((None, candidate))
    } else {
        None
    }
}

/// Result of resolving an in-terminal session address jump (`t1`, `local:t3`, `<machine>:t4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressJumpOutcome {
    /// Session is already mounted in a workspace pane; focus/switch to that pane.
    FocusPane { pane_id: PaneId, session_id: String },
    /// Session exists on daemon but is not mounted in any pane; open it in a new tab.
    OpenInTab { session_id: String },
    /// No live or matching session corresponded to the requested address.
    NotFound { address: String, reason: String },
}

/// Resolves a clicked session address (`t2`, `local:t2`, `prod:t4`) against live `sessions` and
/// `layout`, preferring mounted panes (`FocusPane`) and falling back to a new tab (`OpenInTab`).
pub fn resolve_address_target(
    raw_address: &str,
    sessions: &[SessionInfo],
    layout: &WorkspaceLayout,
) -> AddressJumpOutcome {
    let trimmed = raw_address.trim();
    let Some((machine, short_addr)) = parse_session_address_token(trimmed) else {
        return AddressJumpOutcome::NotFound {
            address: trimmed.to_owned(),
            reason: format!("Invalid session address `{trimmed}`"),
        };
    };

    let wants_local = machine.is_none_or(|m| m.eq_ignore_ascii_case("local"));

    // Collect matching sessions, preferring running sessions over exited ones.
    let mut matches: Vec<&SessionInfo> = sessions
        .iter()
        .filter(|session| {
            let Some(sess_addr) = session.address.as_deref() else {
                return false;
            };
            // Direct full match (e.g. if a remote proxy stores `prod:t4` directly as `address`).
            if sess_addr.eq_ignore_ascii_case(trimmed) {
                return true;
            }
            if !sess_addr.eq_ignore_ascii_case(short_addr) {
                return false;
            }
            let sess_machine = session
                .labels
                .get("machine")
                .map(String::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty());
            if wants_local {
                sess_machine.is_none_or(|m| m.eq_ignore_ascii_case("local"))
            } else {
                let target_machine = machine.unwrap_or_default();
                sess_machine.is_some_and(|m| m.eq_ignore_ascii_case(target_machine))
            }
        })
        .collect();

    matches.sort_by(|a, b| {
        let a_running = !a.process.is_exited();
        let b_running = !b.process.is_exited();
        match (a_running, b_running) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => b.created_at_ms.cmp(&a.created_at_ms),
        }
    });

    let Some(session) = matches.first().copied() else {
        return AddressJumpOutcome::NotFound {
            address: trimmed.to_owned(),
            reason: format!("Session `{trimmed}` not found"),
        };
    };

    let sid = session.id.as_str().to_owned();
    if let Some(pane_id) = layout.find_pane_by_session(&sid) {
        AddressJumpOutcome::FocusPane {
            pane_id,
            session_id: sid,
        }
    } else {
        AddressJumpOutcome::OpenInTab { session_id: sid }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use wells_protocol::{
        AgentKind, AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId,
        SessionMeta,
    };

    use super::*;
    use crate::layout::SplitAxis;

    fn make_session(
        id: &str,
        address: Option<&str>,
        name: Option<&str>,
        state: AgentState,
        running: bool,
        machine: Option<&str>,
        created_at_ms: u64,
    ) -> SessionInfo {
        let mut labels = BTreeMap::new();
        if let Some(m) = machine {
            labels.insert("machine".to_owned(), m.to_owned());
        }
        SessionInfo {
            id: SessionId::new(id),
            address: address.map(str::to_owned),
            name: name.map(str::to_owned),
            labels,
            command: vec!["/bin/sh".to_owned()],
            cwd: "/tmp/wells-address".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms,
            process: if running {
                ProcessState::Running { pid: 4242 }
            } else {
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: created_at_ms + 100,
                }
            },
            status: AgentStatus {
                state,
                app: None,
                message: None,
                updated_at_ms: created_at_ms + 50,
                attention: None,
            },
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Codex),
                ..SessionMeta::default()
            },
        }
    }

    #[test]
    fn parse_session_address_token_accepts_valid_and_rejects_false_positives() {
        assert_eq!(parse_session_address_token("t1"), Some((None, "t1")));
        assert_eq!(parse_session_address_token("t42"), Some((None, "t42")));
        assert_eq!(
            parse_session_address_token("local:t7"),
            Some((Some("local"), "t7"))
        );
        assert_eq!(
            parse_session_address_token("prod:t2"),
            Some((Some("prod"), "t2"))
        );
        assert_eq!(
            parse_session_address_token("gpu-01.us:t19"),
            Some((Some("gpu-01.us"), "t19"))
        );

        for invalid in [
            "",
            "t",
            "t0",
            "t01",
            "T1",
            "test1",
            "utf8",
            "0xt1",
            "a_t1",
            "t1a",
            "t1.rs",
            "http://host/t1",
            "http:t1",
            "https:t2",
            "ssh:t3",
            "12:t1",
            "foo/bar:t1",
            "a:b:t1",
            ":t1",
        ] {
            assert_eq!(
                parse_session_address_token(invalid),
                None,
                "expected `{invalid}` to be rejected as a session address"
            );
        }
    }

    #[test]
    fn resolve_address_target_focuses_mounted_opens_unpaned_and_reports_missing() {
        let mut layout = WorkspaceLayout::default();
        let pane1 = layout.focused_pane_id();
        let pane2 = layout.split_focused(SplitAxis::Horizontal);
        layout.assign_session_to_pane(pane1, Some("s-1".to_owned()));
        layout.assign_session_to_pane(pane2, Some("s-2".to_owned()));

        let sessions = vec![
            make_session(
                "s-1",
                Some("t1"),
                Some("Lead"),
                AgentState::Working,
                true,
                None,
                100,
            ),
            make_session(
                "s-2",
                Some("t2"),
                Some("Mounted"),
                AgentState::Idle,
                true,
                None,
                200,
            ),
            make_session(
                "s-3",
                Some("t3"),
                Some("Bg Worker"),
                AgentState::Working,
                true,
                None,
                300,
            ),
            make_session(
                "s-4",
                Some("t4"),
                Some("Prod Worker"),
                AgentState::Working,
                true,
                Some("prod"),
                400,
            ),
        ];

        // Exact address for mounted session -> FocusPane.
        assert_eq!(
            resolve_address_target("t2", &sessions, &layout),
            AddressJumpOutcome::FocusPane {
                pane_id: pane2,
                session_id: "s-2".to_owned(),
            }
        );

        // `local:` prefix resolves local unpaned session -> OpenInTab.
        assert_eq!(
            resolve_address_target("local:t3", &sessions, &layout),
            AddressJumpOutcome::OpenInTab {
                session_id: "s-3".to_owned(),
            }
        );

        // `<machine>:` prefix matches labeled remote session -> OpenInTab.
        assert_eq!(
            resolve_address_target("prod:t4", &sessions, &layout),
            AddressJumpOutcome::OpenInTab {
                session_id: "s-4".to_owned(),
            }
        );

        // Local lookup must NOT accidentally match a remote-labeled session.
        assert!(matches!(
            resolve_address_target("local:t4", &sessions, &layout),
            AddressJumpOutcome::NotFound { .. }
        ));

        // Unknown address and malformed address return explicit NotFound.
        assert!(matches!(
            resolve_address_target("t99", &sessions, &layout),
            AddressJumpOutcome::NotFound { .. }
        ));
        assert!(matches!(
            resolve_address_target("t0", &sessions, &layout),
            AddressJumpOutcome::NotFound { .. }
        ));
    }
}

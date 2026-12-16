//! Pure headless state machine, background-job classification, and session-address jump resolver
//! for Background Job Peek & Parking (`F29`).

use std::cmp::Ordering;

use wells_protocol::{AgentState, SessionInfo};

use crate::layout::{PaneId, WorkspaceLayout};
use crate::state::{AgentVisual, AppState};

/// Default number of scrollback/screen lines requested for a read-only peek preview.
pub const PEEK_READ_LINES: usize = 160;

/// Maximum number of lines retained in memory for the read-only peek preview buffer.
pub const MAX_PEEK_LINES: usize = 300;

/// A background (unpaned) or explicitly parked daemon session shown in the Background/Parked tray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundJobEntry {
    /// Stable daemon session ID.
    pub session_id: String,
    /// Optional monotonic short terminal address (`t1`, `t2`, ...).
    pub address: Option<String>,
    /// Human-readable session name or short ID.
    pub display_name: String,
    /// Resolved agent icon, short code, and brand accent color.
    pub agent: AgentVisual,
    /// Working directory for the session.
    pub cwd: String,
    /// Current agent status (`Blocked`, `Error`, `Working`, `Done`, `Idle`).
    pub status: AgentState,
    /// `true` when the underlying OS process is still running.
    pub running: bool,
    /// `true` when explicitly parked in [`WorkspaceLayout::parked_session_ids`].
    pub parked: bool,
    /// `true` when not mounted in any pane across any Space or tab.
    pub unpaned: bool,
    /// Optional status/attention detail line.
    pub status_message: Option<String>,
    /// Creation timestamp (epoch ms).
    pub created_at_ms: u64,
}

/// Pure read-only Peek Panel state machine.
///
/// Opening, pinning, switching, or closing Peek NEVER mutates daemon process lifecycle and
/// NEVER steals main terminal focus unless the user explicitly interacts with a Peek control.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PeekState {
    /// Whether the Peek panel is currently visible.
    pub open: bool,
    /// Session ID currently being previewed.
    pub session_id: Option<String>,
    /// When `true`, Peek stays open across outside clicks, pane/tab switches, and `Esc`.
    pub pinned: bool,
    /// `true` while awaiting an initial or refreshed `session.read` snapshot.
    pub loading: bool,
    /// Latest read-only output lines rendered in the Peek viewport.
    pub lines: Vec<String>,
    /// Optional non-fatal error message when fetching preview output failed.
    pub error: Option<String>,
    /// Timestamp (epoch ms) of the most recent snapshot applied.
    pub last_fetched_ms: u64,
}

impl PeekState {
    /// Opens (or switches) the Peek panel to preview `session_id` without modifying `pinned`
    /// if already open, or starting unpinned when opening from closed state.
    pub fn open_session(&mut self, session_id: String) {
        let same_session = self.open && self.session_id.as_deref() == Some(session_id.as_str());
        if !self.open {
            self.pinned = false;
        }
        self.open = true;
        self.session_id = Some(session_id);
        self.error = None;
        if !same_session {
            self.lines.clear();
            self.loading = true;
            self.last_fetched_ms = 0;
        }
    }

    /// Explicitly closes the Peek panel (even if pinned) and resets transient preview state.
    pub fn close(&mut self) {
        self.open = false;
        self.session_id = None;
        self.pinned = false;
        self.loading = false;
        self.lines.clear();
        self.error = None;
        self.last_fetched_ms = 0;
    }

    /// Dismisses the Peek panel ONLY when it is open and unpinned.
    ///
    /// Returns `true` when the panel was dismissed; returns `false` when closed or pinned.
    pub fn dismiss_if_unpinned(&mut self) -> bool {
        if self.open && !self.pinned {
            self.close();
            true
        } else {
            false
        }
    }

    /// Toggles the pinned flag while open and returns the resulting `pinned` state.
    pub fn toggle_pin(&mut self) -> bool {
        if !self.open {
            return false;
        }
        self.pinned = !self.pinned;
        self.pinned
    }

    /// Applies a read-only output snapshot if it matches the currently peeked session.
    pub fn apply_snapshot(&mut self, session_id: &str, content: &str, fetched_at_ms: u64) -> bool {
        if !self.open || self.session_id.as_deref() != Some(session_id) {
            return false;
        }
        let mut lines: Vec<String> = if content.is_empty() {
            Vec::new()
        } else {
            content.split('\n').map(str::to_owned).collect()
        };
        if lines.len() > MAX_PEEK_LINES {
            let drain = lines.len() - MAX_PEEK_LINES;
            lines.drain(..drain);
        }
        self.lines = lines;
        self.loading = false;
        self.error = None;
        self.last_fetched_ms = fetched_at_ms;
        true
    }

    /// Seeds preview lines immediately from an in-memory buffer (e.g. a mounted pane's grid)
    /// while awaiting a fresh daemon read.
    pub fn seed_lines(&mut self, session_id: &str, mut lines: Vec<String>) -> bool {
        if !self.open || self.session_id.as_deref() != Some(session_id) {
            return false;
        }
        if lines.len() > MAX_PEEK_LINES {
            let drain = lines.len() - MAX_PEEK_LINES;
            lines.drain(..drain);
        }
        self.lines = lines;
        self.loading = false;
        true
    }

    /// Records a preview fetch error if it matches the currently peeked session.
    pub fn apply_error(&mut self, session_id: &str, message: String) -> bool {
        if !self.open || self.session_id.as_deref() != Some(session_id) {
            return false;
        }
        self.loading = false;
        self.error = Some(message);
        true
    }

    /// Updates state if the currently peeked session vanished from the daemon session list.
    pub fn reconcile_sessions(&mut self, sessions: &[SessionInfo]) {
        if !self.open {
            return;
        }
        let Some(ref target_id) = self.session_id else {
            self.close();
            return;
        };
        if !sessions.iter().any(|s| s.id.as_str() == target_id) {
            self.loading = false;
            if self.error.is_none() {
                self.error = Some("Session is no longer tracked by daemon".to_owned());
            }
        }
    }
}

/// Collects all background (unpaned) and explicitly parked sessions from `state`, sorted by
/// urgency (running attention -> running working -> parked/running -> exited) and recency.
pub fn collect_background_jobs(state: &AppState) -> Vec<BackgroundJobEntry> {
    let mounted = state.layout.mounted_session_ids();
    let mut entries: Vec<BackgroundJobEntry> = state
        .sessions
        .iter()
        .filter_map(|session| {
            let sid = session.id.as_str();
            let unpaned = !mounted.contains(sid);
            let parked = state.layout.is_session_parked(sid);
            if !unpaned && !parked {
                return None;
            }
            let running = !session.process.is_exited();
            let display_name = session
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    session
                        .address
                        .clone()
                        .unwrap_or_else(|| sid.chars().take(8).collect())
                });
            let status_message = session
                .status
                .attention
                .as_ref()
                .and_then(|att| att.reason.clone())
                .or_else(|| session.status.message.clone())
                .or_else(|| session.meta.task_summary.clone());
            Some(BackgroundJobEntry {
                session_id: sid.to_owned(),
                address: session.address.clone(),
                display_name,
                agent: state.agent_visual_for(session),
                cwd: session.cwd.clone(),
                status: session.status.state,
                running,
                parked,
                unpaned,
                status_message,
                created_at_ms: session.created_at_ms,
            })
        })
        .collect();

    entries.sort_by(|a, b| {
        background_job_rank(a)
            .cmp(&background_job_rank(b))
            .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    entries
}

fn background_job_rank(entry: &BackgroundJobEntry) -> (u8, u8) {
    let urgency = if !entry.running {
        5
    } else {
        match entry.status {
            AgentState::Blocked => 0,
            AgentState::Error => 1,
            AgentState::Working => 2,
            AgentState::Done => 3,
            AgentState::Idle => 4,
        }
    };
    let parked_bias = if entry.parked { 0 } else { 1 };
    (urgency, parked_bias)
}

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
    /// Session exists on daemon but is not mounted in any pane; open it in the Peek panel.
    OpenPeek { session_id: String },
    /// No live or matching session corresponded to the requested address.
    NotFound { address: String, reason: String },
}

/// Resolves a clicked session address (`t2`, `local:t2`, `prod:t4`) against live `sessions` and
/// `layout`, preferring mounted panes (`FocusPane`) and falling back to Peek (`OpenPeek`) for
/// background/unpaned sessions.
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
        AddressJumpOutcome::OpenPeek { session_id: sid }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use wells_protocol::{
        AgentKind, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionMeta,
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
            cwd: "/tmp/wells-peek".to_owned(),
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
    fn f29_collect_background_jobs_classifies_unpaned_and_parked_sorted_by_urgency() {
        let mut state = AppState::default();
        let pane1 = state.layout.focused_pane_id();
        state.apply_sessions(vec![
            make_session(
                "s-mounted",
                Some("t1"),
                Some("Main"),
                AgentState::Working,
                true,
                None,
                100,
            ),
            make_session(
                "s-bg-idle",
                Some("t2"),
                Some("Bg Idle"),
                AgentState::Idle,
                true,
                None,
                200,
            ),
            make_session(
                "s-bg-blocked",
                Some("t3"),
                Some("Bg Blocked"),
                AgentState::Blocked,
                true,
                None,
                300,
            ),
            make_session(
                "s-bg-exited",
                Some("t4"),
                Some("Bg Done"),
                AgentState::Done,
                false,
                None,
                400,
            ),
        ]);
        state
            .layout
            .assign_session_to_pane(pane1, Some("s-mounted".to_owned()));
        state.layout.park_session("s-bg-idle");

        let jobs = collect_background_jobs(&state);
        let ids: Vec<&str> = jobs.iter().map(|j| j.session_id.as_str()).collect();
        assert_eq!(ids, vec!["s-bg-blocked", "s-bg-idle", "s-bg-exited"]);
        assert!(!jobs.iter().any(|j| j.session_id == "s-mounted"));
        assert!(jobs[0].unpaned && !jobs[0].parked);
        assert!(jobs[1].unpaned && jobs[1].parked);
        assert!(!jobs[2].running);
    }

    #[test]
    fn f29_peek_state_pin_unpin_dismiss_and_snapshot_reconciliation() {
        let mut peek = PeekState::default();
        assert!(!peek.dismiss_if_unpinned());
        assert!(!peek.toggle_pin());

        peek.open_session("s-bg".to_owned());
        assert!(peek.open);
        assert!(!peek.pinned);
        assert!(peek.loading);

        // Stale snapshot for a different session is ignored.
        assert!(!peek.apply_snapshot("s-other", "wrong output", 10));
        assert!(peek.lines.is_empty());

        // Matching snapshot populates lines and clears loading/error.
        assert!(peek.apply_snapshot("s-bg", "line 1\nline 2", 20));
        assert!(!peek.loading);
        assert_eq!(peek.lines, vec!["line 1", "line 2"]);

        // Pinning protects against dismiss_if_unpinned.
        assert!(peek.toggle_pin());
        assert!(!peek.dismiss_if_unpinned());
        assert!(peek.open);

        // Switching peek target while pinned preserves pinned state.
        peek.open_session("s-bg-2".to_owned());
        assert!(peek.open);
        assert!(peek.pinned);
        assert_eq!(peek.session_id.as_deref(), Some("s-bg-2"));

        // Error branch sets error and clears loading.
        assert!(peek.apply_error("s-bg-2", "session read timed out".to_owned()));
        assert_eq!(peek.error.as_deref(), Some("session read timed out"));
        assert!(!peek.loading);

        // Unpinning allows dismiss_if_unpinned to close cleanly.
        assert!(!peek.toggle_pin());
        assert!(peek.dismiss_if_unpinned());
        assert!(!peek.open);
        assert!(peek.session_id.is_none());

        // Reconciling vanished session records non-fatal error without panicking.
        peek.open_session("s-vanished".to_owned());
        peek.reconcile_sessions(&[]);
        assert!(peek.error.is_some());
        assert!(!peek.loading);
    }

    #[test]
    fn f29_parse_session_address_token_accepts_valid_and_rejects_false_positives() {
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
    fn f29_resolve_address_target_focuses_mounted_peeks_unpaned_and_reports_missing() {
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

        // `local:` prefix resolves local unpaned session -> OpenPeek.
        assert_eq!(
            resolve_address_target("local:t3", &sessions, &layout),
            AddressJumpOutcome::OpenPeek {
                session_id: "s-3".to_owned(),
            }
        );

        // `<machine>:` prefix matches labeled remote session -> OpenPeek.
        assert_eq!(
            resolve_address_target("prod:t4", &sessions, &layout),
            AddressJumpOutcome::OpenPeek {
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

//! Chunk-safe streaming scanner and parser for the OSC 7501 Program Status Protocol.
//!
//! Recognizes both String Terminator (`ESC \`, `\x1b\\`) and Bell (`BEL`, `\x07`) sequences:
//! - Status updates: `\x1b]7501;state=<state>[:app=<app>][:message=<msg>](\x1b\\|\x07)`
//! - Capability probe: `\x1b]7501;?(\x1b\\|\x07)` -> daemon replies with [`OSC7501_PROBE_ACK`]
//!
//! Enforces [`MAX_OSC7501_PAYLOAD_LEN`] so malformed or unclosed sequences cannot consume
//! unbounded memory or stall subsequent valid sequences.

use std::str::FromStr;

use wells_protocol::AgentState;

/// Maximum permitted OSC 7501 payload size in bytes before an unclosed sequence is aborted.
pub const MAX_OSC7501_PAYLOAD_LEN: usize = 4096;

/// Capability probe acknowledgement written back to the PTY stdin on `\x1b]7501;?`.
pub const OSC7501_PROBE_ACK: &[u8] = b"\x1b]7501;ok\x1b\\";

const OSC7501_PREFIX: &[u8] = b"7501;";

/// Parsed semantic status update extracted from an OSC 7501 payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osc7501Update {
    /// Normalized semantic agent state (`needs_you` / `needs-you` -> [`AgentState::Blocked`]).
    pub state: AgentState,
    /// Optional reporting application identifier (e.g., `"claude"`, `"codex"`).
    pub app: Option<String>,
    /// Optional human-readable status message.
    pub message: Option<String>,
    /// Optional vendor-native agent session/conversation hash (`session_hash=` / `sid=`).
    pub session_hash: Option<String>,
    /// Optional short task summary (`task=`).
    pub task: Option<String>,
}

/// High-level event produced by [`Osc7501Scanner::feed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Osc7501Event {
    /// Child process queried host OSC 7501 support via `\x1b]7501;?`.
    Probe,
    /// Child process emitted a semantic agent status update.
    Status(Osc7501Update),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ScanState {
    #[default]
    Ground,
    /// Saw `ESC` (`0x1b`), expecting `]` for an OSC introducer.
    Esc,
    /// Saw `ESC ]`, matching `7501;` at byte offset `matched`.
    OscPrefix { matched: usize },
    /// Inside `ESC ] 7501 ; <payload>`, buffering bytes up to [`MAX_OSC7501_PAYLOAD_LEN`].
    Payload,
    /// Saw `ESC` inside payload; expecting `\` to complete ST (`ESC \`).
    PayloadEsc,
}

/// Stateful byte-oriented scanner that extracts [`Osc7501Event`]s across arbitrary PTY read chunks.
#[derive(Debug, Default)]
pub struct Osc7501Scanner {
    state: ScanState,
    payload: Vec<u8>,
}

impl Osc7501Scanner {
    /// Creates a new [`Osc7501Scanner`] in the ground state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds raw PTY output bytes into the scanner and returns any completed [`Osc7501Event`]s.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Osc7501Event> {
        let mut events = Vec::new();

        for &b in bytes {
            match self.state {
                ScanState::Ground => {
                    if b == 0x1b {
                        self.state = ScanState::Esc;
                    }
                }
                ScanState::Esc => match b {
                    b']' => {
                        self.state = ScanState::OscPrefix { matched: 0 };
                    }
                    0x1b => {
                        // Stay in Esc so `\x1b\x1b]7501;...` still matches the second ESC.
                        self.state = ScanState::Esc;
                    }
                    _ => {
                        self.state = ScanState::Ground;
                    }
                },
                ScanState::OscPrefix { matched } => {
                    if b == OSC7501_PREFIX[matched] {
                        let next = matched + 1;
                        if next == OSC7501_PREFIX.len() {
                            self.payload.clear();
                            self.state = ScanState::Payload;
                        } else {
                            self.state = ScanState::OscPrefix { matched: next };
                        }
                    } else if b == 0x1b {
                        // A fresh ESC interrupts an incomplete OSC prefix.
                        self.state = ScanState::Esc;
                    } else {
                        self.state = ScanState::Ground;
                    }
                }
                ScanState::Payload => match b {
                    0x07 => {
                        if let Some(ev) = parse_osc7501_payload(&self.payload) {
                            events.push(ev);
                        }
                        self.payload.clear();
                        self.state = ScanState::Ground;
                    }
                    0x1b => {
                        self.state = ScanState::PayloadEsc;
                    }
                    _ => {
                        if self.payload.len() >= MAX_OSC7501_PAYLOAD_LEN {
                            // Abort oversized/unclosed sequence immediately and resume scanning.
                            self.payload.clear();
                            self.state = ScanState::Ground;
                        } else {
                            self.payload.push(b);
                        }
                    }
                },
                ScanState::PayloadEsc => match b {
                    b'\\' => {
                        if let Some(ev) = parse_osc7501_payload(&self.payload) {
                            events.push(ev);
                        }
                        self.payload.clear();
                        self.state = ScanState::Ground;
                    }
                    b']' => {
                        // Unclosed payload was interrupted by a new OSC introducer (`ESC ]`).
                        self.payload.clear();
                        self.state = ScanState::OscPrefix { matched: 0 };
                    }
                    0x1b => {
                        // Stray ESC inside unclosed payload followed by another ESC.
                        self.payload.clear();
                        self.state = ScanState::Esc;
                    }
                    _ => {
                        // Unclosed payload was interrupted by a non-OSC escape (e.g. CSI `ESC [`).
                        self.payload.clear();
                        self.state = ScanState::Ground;
                    }
                },
            }
        }

        events
    }
}

/// Parses an OSC 7501 payload slice (without introducer or terminator) into an [`Osc7501Event`].
pub fn parse_osc7501_payload(raw: &[u8]) -> Option<Osc7501Event> {
    let text = std::str::from_utf8(raw).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "?" {
        return Some(Osc7501Event::Probe);
    }

    let mut state: Option<AgentState> = None;
    let mut app: Option<String> = None;
    let mut message: Option<String> = None;
    let mut session_hash: Option<String> = None;
    let mut task: Option<String> = None;

    let bytes = trimmed.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;

    while pos < len {
        // Skip empty segments / repeated delimiters.
        while pos < len && matches!(bytes[pos], b':' | b';') {
            pos += 1;
        }
        if pos >= len {
            break;
        }

        // Find the next `:` or `;` delimiter for non-free-text fields.
        let mut delim = pos;
        while delim < len && !matches!(bytes[delim], b':' | b';') {
            delim += 1;
        }

        let segment = &trimmed[pos..delim];
        let Some(eq_rel) = segment.find('=') else {
            // Skip malformed segment without `=`.
            pos = if delim < len { delim + 1 } else { len };
            continue;
        };

        let key = segment[..eq_rel].trim();
        let val_start = pos + eq_rel + 1;

        if key.eq_ignore_ascii_case("message") {
            let val_end = find_free_text_end(trimmed, val_start);
            let value = trimmed[val_start..val_end].trim();
            message = if value.is_empty() {
                None
            } else {
                Some(value.to_owned())
            };
            pos = if val_end < len { val_end + 1 } else { len };
        } else if key.eq_ignore_ascii_case("task") {
            let val_end = find_free_text_end(trimmed, val_start);
            let value = trimmed[val_start..val_end].trim();
            task = if value.is_empty() {
                None
            } else {
                Some(value.to_owned())
            };
            pos = if val_end < len { val_end + 1 } else { len };
        } else {
            let value = trimmed[val_start..delim].trim();
            if key.eq_ignore_ascii_case("state") {
                match AgentState::from_str(value) {
                    Ok(parsed) => state = Some(parsed),
                    Err(_) => return None,
                }
            } else if key.eq_ignore_ascii_case("app") {
                app = if value.is_empty() {
                    None
                } else {
                    Some(value.to_owned())
                };
            } else if key.eq_ignore_ascii_case("session_hash") || key.eq_ignore_ascii_case("sid") {
                session_hash = if value.is_empty() {
                    None
                } else {
                    Some(value.to_owned())
                };
            }
            pos = if delim < len { delim + 1 } else { len };
        }
    }

    let state = state?;
    Some(Osc7501Event::Status(Osc7501Update {
        state,
        app,
        message,
        session_hash,
        task,
    }))
}

/// Scans from `start` until a `:` or `;` delimiter that is immediately followed by a known
/// OSC 7501 key prefix, allowing colons, URLs, timestamps, and semicolons inside `message=`
/// and `task=` text.
fn find_free_text_end(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if matches!(bytes[i], b':' | b';') {
            let rest = &s[i + 1..];
            if starts_with_known_key(rest) {
                return i;
            }
        }
        i += 1;
    }
    bytes.len()
}

fn starts_with_known_key(rest: &str) -> bool {
    const KNOWN_KEYS: [&str; 6] = [
        "state=",
        "app=",
        "message=",
        "session_hash=",
        "sid=",
        "task=",
    ];
    KNOWN_KEYS.iter().any(|prefix| {
        rest.len() >= prefix.len()
            && rest.is_char_boundary(prefix.len())
            && rest[..prefix.len()].eq_ignore_ascii_case(prefix)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_byte_by_byte(bytes: &[u8]) -> Vec<Osc7501Event> {
        let mut scanner = Osc7501Scanner::new();
        let mut out = Vec::new();
        for b in bytes {
            out.extend(scanner.feed(std::slice::from_ref(b)));
        }
        out
    }

    fn feed_in_chunks(bytes: &[u8], chunk_size: usize) -> Vec<Osc7501Event> {
        let mut scanner = Osc7501Scanner::new();
        let mut out = Vec::new();
        for chunk in bytes.chunks(chunk_size) {
            out.extend(scanner.feed(chunk));
        }
        out
    }

    fn status_ev(state: AgentState, app: Option<&str>, message: Option<&str>) -> Osc7501Event {
        Osc7501Event::Status(Osc7501Update {
            state,
            app: app.map(str::to_owned),
            message: message.map(str::to_owned),
            session_hash: None,
            task: None,
        })
    }

    #[test]
    fn parses_st_and_bel_sequences_single_shot_and_1_byte_split() {
        let stream = concat!(
            "\x1b]7501;state=working\x1b\\",
            "\x1b]7501;state=blocked:app=claude:message=Approve rm?\x07",
            "\x1b]7501;state=done;app=codex;message=All green\x1b\\",
            "\x1b]7501;state=error:message=Build failed\x07",
            "\x1b]7501;state=idle\x1b\\",
        )
        .as_bytes();

        let expected = vec![
            status_ev(AgentState::Working, None, None),
            status_ev(AgentState::Blocked, Some("claude"), Some("Approve rm?")),
            status_ev(AgentState::Done, Some("codex"), Some("All green")),
            status_ev(AgentState::Error, None, Some("Build failed")),
            status_ev(AgentState::Idle, None, None),
        ];

        let mut single = Osc7501Scanner::new();
        assert_eq!(single.feed(stream), expected);
        assert_eq!(feed_byte_by_byte(stream), expected);

        for chunk_size in [2, 3, 5, 7, 13] {
            assert_eq!(
                feed_in_chunks(stream, chunk_size),
                expected,
                "chunk_size={chunk_size}"
            );
        }
    }

    #[test]
    fn handles_interleaved_text_utf8_csi_and_other_osc_sequences() {
        let mut stream = Vec::new();
        stream.extend_from_slice("普通輸出 繁體中文 🚀 ".as_bytes());
        stream.extend_from_slice(b"\x1b[1;32mGREEN\x1b[0m ");
        stream.extend_from_slice(b"\x1b]0;Window Title\x07");
        stream.extend_from_slice(b"\x1b]7500;state=working\x07");
        stream.extend_from_slice(b"\x1b]75010;state=working\x1b\\");
        stream.extend_from_slice(
            "\x1b]7501;state=needs_you:app=claude:message=需要授權 🚀: 執行測試？\x1b\\".as_bytes(),
        );
        stream.extend_from_slice(b"\x1b]0;Other Title\x1b\\");
        stream.extend_from_slice("後續文字 ✅\n".as_bytes());
        stream.extend_from_slice(b"\x1b]7501;state=done\x07");

        let expected = vec![
            status_ev(
                AgentState::Blocked,
                Some("claude"),
                Some("需要授權 🚀: 執行測試？"),
            ),
            status_ev(AgentState::Done, None, None),
        ];

        let mut single = Osc7501Scanner::new();
        assert_eq!(single.feed(&stream), expected);
        assert_eq!(feed_byte_by_byte(&stream), expected);
    }

    #[test]
    fn parses_aliases_case_insensitivity_colons_in_message_and_field_ordering() {
        // needs_you / needs-you & uppercase keys/values
        assert_eq!(
            parse_osc7501_payload(b"STATE=NEEDS_YOU:APP=claude"),
            Some(status_ev(AgentState::Blocked, Some("claude"), None))
        );
        assert_eq!(
            parse_osc7501_payload(b"state=Needs-You;app=aider"),
            Some(status_ev(AgentState::Blocked, Some("aider"), None))
        );

        // Message containing colons, URLs, timestamps, spaces, and semicolons
        assert_eq!(
            parse_osc7501_payload(
                b"state=blocked:app=claude:message=Error at 12:34:56: check https://a.test:8080; retry?"
            ),
            Some(status_ev(
                AgentState::Blocked,
                Some("claude"),
                Some("Error at 12:34:56: check https://a.test:8080; retry?"),
            ))
        );

        // `message=` before `state=` and `app=`
        assert_eq!(
            parse_osc7501_payload(b"message=Port 8080: busy:state=error:app=srv"),
            Some(status_ev(
                AgentState::Error,
                Some("srv"),
                Some("Port 8080: busy"),
            ))
        );

        // Unknown keys ignored; empty app/message normalized to None
        assert_eq!(
            parse_osc7501_payload(b"state=working:extra=ignored:app=:message=   "),
            Some(status_ev(AgentState::Working, None, None))
        );
    }

    #[test]
    fn parses_session_hash_sid_alias_and_task_across_chunk_boundaries() {
        let stream = concat!(
            "\x1b]7501;state=working:app=claude:session_hash=sess_01abc99:task=Fix auth: step 1\x1b\\",
            "\x1b]7501;state=blocked;sid=thr-8899aa;message=Approve git push?;task=Deploy prod\x07",
            "\x1b]7501;state=done:SID=:task=   \x1b\\",
        )
        .as_bytes();

        let expected = vec![
            Osc7501Event::Status(Osc7501Update {
                state: AgentState::Working,
                app: Some("claude".into()),
                message: None,
                session_hash: Some("sess_01abc99".into()),
                task: Some("Fix auth: step 1".into()),
            }),
            Osc7501Event::Status(Osc7501Update {
                state: AgentState::Blocked,
                app: None,
                message: Some("Approve git push?".into()),
                session_hash: Some("thr-8899aa".into()),
                task: Some("Deploy prod".into()),
            }),
            Osc7501Event::Status(Osc7501Update {
                state: AgentState::Done,
                app: None,
                message: None,
                session_hash: None,
                task: None,
            }),
        ];

        let mut single = Osc7501Scanner::new();
        assert_eq!(single.feed(stream), expected);
        assert_eq!(feed_byte_by_byte(stream), expected);
        for chunk_size in [2, 3, 7] {
            assert_eq!(
                feed_in_chunks(stream, chunk_size),
                expected,
                "chunk_size={chunk_size}"
            );
        }
    }

    #[test]
    fn parses_capability_probe_st_bel_and_1_byte_split() {
        let stream = b"boot\x1b]7501;?\x1b\\mid\x1b]7501;?\x07end\x1b]7501; ? \x1b\\";
        let expected = vec![
            Osc7501Event::Probe,
            Osc7501Event::Probe,
            Osc7501Event::Probe,
        ];

        let mut single = Osc7501Scanner::new();
        assert_eq!(single.feed(stream), expected);
        assert_eq!(feed_byte_by_byte(stream), expected);
    }

    #[test]
    fn ignores_malformed_payloads_and_recovers_from_stray_escapes() {
        let bad_payloads: &[&[u8]] = &[
            b"",
            b"   ",
            b"app=claude:message=missing state",
            b"state=bogus:app=claude",
            b"state=working:state=invalid",
            b"not-a-kv-pair",
            &[
                0xff, 0xfe, b's', b't', b'a', b't', b'e', b'=', b'd', b'o', b'n', b'e',
            ],
        ];
        for raw in bad_payloads {
            assert_eq!(
                parse_osc7501_payload(raw),
                None,
                "expected None for malformed payload {raw:?}"
            );
        }

        // Stray ESCs & unclosed sequences interrupted by fresh valid sequences
        let stream = concat!(
            "\x1b\x1b]7501;state=working\x07",
            "\x1b]75\x1b]7501;state=blocked\x07",
            "\x1b]7501;state=error", // unclosed, interrupted directly by new OSC 7501
            "\x1b]7501;state=done\x07",
            "\x1b]7501;state=error", // unclosed, interrupted by CSI color code
            "\x1b[32mgreen\x1b[0m",
            "\x1b]7501;state=idle\x1b\\",
            "\x1b]7501;state=error\x1b\x1b\\", // stray double ESC before ST must NOT emit error
            "\x1b]7501;state=error\x1b\x1b]7501;?\x1b\\", // double ESC then fresh probe
        )
        .as_bytes();

        let expected = vec![
            status_ev(AgentState::Working, None, None),
            status_ev(AgentState::Blocked, None, None),
            status_ev(AgentState::Done, None, None),
            status_ev(AgentState::Idle, None, None),
            Osc7501Event::Probe,
        ];

        let mut single = Osc7501Scanner::new();
        assert_eq!(single.feed(stream), expected);
        assert_eq!(feed_byte_by_byte(stream), expected);
    }

    #[test]
    fn enforces_max_payload_len_and_recovers_for_next_valid_sequence() {
        // Exact limit (4096 bytes) is accepted.
        let prefix = b"state=blocked:message=";
        let exact_msg_len = MAX_OSC7501_PAYLOAD_LEN - prefix.len();
        let mut exact_seq = Vec::new();
        exact_seq.extend_from_slice(b"\x1b]7501;");
        exact_seq.extend_from_slice(prefix);
        exact_seq.extend(std::iter::repeat_n(b'x', exact_msg_len));
        exact_seq.push(0x07);

        let mut scanner = Osc7501Scanner::new();
        let events = scanner.feed(&exact_seq);
        assert_eq!(events.len(), 1);
        match &events[0] {
            Osc7501Event::Status(update) => {
                assert_eq!(update.state, AgentState::Blocked);
                assert_eq!(update.message.as_deref().map(str::len), Some(exact_msg_len));
            }
            other => panic!("expected Status, got {other:?}"),
        }

        // Oversized unclosed sequence (> 4096 bytes) must abort without unbounded memory
        // and immediately resume scanning subsequent valid sequences.
        let mut oversized = Vec::new();
        oversized.extend_from_slice(b"\x1b]7501;state=working:message=");
        oversized.extend(std::iter::repeat_n(b'A', MAX_OSC7501_PAYLOAD_LEN * 2));
        oversized.push(0x07); // late terminator for aborted sequence must NOT emit
        oversized.extend_from_slice(b"normal output");
        oversized.extend_from_slice(b"\x1b]7501;state=done:app=claude\x1b\\");

        let mut bounded_scanner = Osc7501Scanner::new();
        let recovered = bounded_scanner.feed(&oversized);
        assert!(
            bounded_scanner.payload.capacity() <= MAX_OSC7501_PAYLOAD_LEN * 2,
            "scanner buffer must remain strictly bounded"
        );
        assert_eq!(
            recovered,
            vec![status_ev(AgentState::Done, Some("claude"), None)]
        );

        // Byte-by-byte oversized recovery must match identically.
        assert_eq!(feed_byte_by_byte(&oversized), recovered);
    }
}

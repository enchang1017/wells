//! Chunk-safe streaming scanner and parser for OSC 7 (current working directory) and
//! OSC 7577 (Program Resume Protocol & terminal recovery metadata) (F39, ADR-0023).
//!
//! Recognizes both String Terminator (`ESC \`, `\x1b\\`) and Bell (`BEL`, `\x07`) terminators:
//! - OSC 7: `\x1b]7;file://<host>/<percent-encoded-path>(\x1b\\|\x07)`
//! - OSC 7577: `\x1b]7577;<key=value pairs separated by ; or :>(\x1b\\|\x07)`
//!
//! Enforces [`MAX_OSC_RECOVERY_PAYLOAD_LEN`] so malformed or unclosed sequences cannot consume
//! unbounded memory or stall subsequent valid sequences.

use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum permitted OSC 7 / OSC 7577 payload size in bytes before an unclosed sequence is aborted.
pub const MAX_OSC_RECOVERY_PAYLOAD_LEN: usize = 4096;

/// Environment variable injected per PTY session for OSC 7577 MAC authentication.
pub const ENV_OSC7577_TOKEN: &str = "OSC7577_TOKEN";

const OSC7577_PREFIX: &[u8] = b"7577;";

static TOKEN_FALLBACK_SEQ: AtomicU64 = AtomicU64::new(1);

/// Parsed recovery metadata extracted from an OSC 7577 payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osc7577Update {
    /// Optional working directory reported in the sequence (raw path or decoded `file://` URI).
    pub cwd: Option<String>,
    /// Optional decoded argument vector from base64-encoded `argv=` (JSON array or NUL-separated).
    pub argv: Option<Vec<String>>,
    /// Optional raw command string from `resume=` or `cmd=`.
    pub resume_cmd: Option<String>,
    /// Optional coding agent identifier from `agent=`.
    pub agent: Option<String>,
    /// Optional vendor-native session/conversation hash from `session_hash=`, `session=`, or `sid=`.
    pub session_hash: Option<String>,
    /// Optional preservation hint from `preserve=1|true|0|false`.
    /// Note: per ADR-0023, an untrusted PTY hint NEVER unilaterally opts a session into preservation.
    pub preserve_hint: Option<bool>,
    /// Optional PID reported by the child program (`pid=`).
    pub pid: Option<u32>,
    /// Optional UNIX timestamp reported by the child program (`time=`).
    pub time: Option<u64>,
    /// Optional hex SHA-256 MAC bound to `OSC7577_TOKEN` (`mac=`).
    pub mac: Option<String>,
    /// Canonical payload text with the `mac=...` field removed, used for MAC verification.
    pub body_without_mac: String,
}

/// High-level recovery/directory event produced by [`OscRecoveryScanner::feed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OscRecoveryEvent {
    /// Child shell/program reported its current working directory via OSC 7.
    Cwd(String),
    /// Child program reported resume/recovery metadata via OSC 7577.
    Resume(Osc7577Update),
    /// Child program cleared its OSC 7577 resume registration via `clear=1`.
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OscKind {
    Osc7,
    Osc7577,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ScanState {
    #[default]
    Ground,
    /// Saw `ESC` (`0x1b`), expecting `]`.
    Esc,
    /// Saw `ESC ]`, expecting `7` for OSC 7 or OSC 7577.
    OscStart,
    /// Saw `ESC ] 7`, expecting `;` (OSC 7) or `5` (OSC 7577).
    OscAfter7,
    /// Saw `ESC ] 75`, matching remaining bytes of `7577;` starting at `matched` (2..5).
    Osc7577Prefix { matched: usize },
    /// Buffering payload bytes up to [`MAX_OSC_RECOVERY_PAYLOAD_LEN`].
    Payload(OscKind),
    /// Saw `ESC` inside payload; expecting `\` to complete ST (`ESC \`).
    PayloadEsc(OscKind),
}

/// Stateful byte-oriented scanner that extracts OSC 7 and OSC 7577 events across arbitrary
/// PTY read chunk boundaries (including 1-byte splits).
#[derive(Debug)]
pub struct OscRecoveryScanner {
    state: ScanState,
    payload: Vec<u8>,
    local_hostname: Option<String>,
}

impl Default for OscRecoveryScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl OscRecoveryScanner {
    /// Creates a new [`OscRecoveryScanner`] using the current machine's local hostname for
    /// OSC 7 host verification.
    pub fn new() -> Self {
        Self::with_local_hostname(current_local_hostname())
    }

    /// Creates a scanner with an explicit local hostname (useful for deterministic unit tests).
    pub fn with_local_hostname(local_hostname: Option<String>) -> Self {
        Self {
            state: ScanState::Ground,
            payload: Vec::new(),
            local_hostname,
        }
    }

    /// Feeds raw PTY output bytes and returns any completed [`OscRecoveryEvent`]s.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<OscRecoveryEvent> {
        let mut events = Vec::new();

        for &b in bytes {
            match self.state {
                ScanState::Ground => {
                    if b == 0x1b {
                        self.state = ScanState::Esc;
                    }
                }
                ScanState::Esc => match b {
                    b']' => self.state = ScanState::OscStart,
                    0x1b => self.state = ScanState::Esc,
                    _ => self.state = ScanState::Ground,
                },
                ScanState::OscStart => match b {
                    b'7' => self.state = ScanState::OscAfter7,
                    0x1b => self.state = ScanState::Esc,
                    _ => self.state = ScanState::Ground,
                },
                ScanState::OscAfter7 => match b {
                    b';' => {
                        self.payload.clear();
                        self.state = ScanState::Payload(OscKind::Osc7);
                    }
                    b'5' => {
                        self.state = ScanState::Osc7577Prefix { matched: 2 };
                    }
                    0x1b => self.state = ScanState::Esc,
                    _ => self.state = ScanState::Ground,
                },
                ScanState::Osc7577Prefix { matched } => {
                    if b == OSC7577_PREFIX[matched] {
                        let next = matched + 1;
                        if next == OSC7577_PREFIX.len() {
                            self.payload.clear();
                            self.state = ScanState::Payload(OscKind::Osc7577);
                        } else {
                            self.state = ScanState::Osc7577Prefix { matched: next };
                        }
                    } else if b == 0x1b {
                        self.state = ScanState::Esc;
                    } else {
                        self.state = ScanState::Ground;
                    }
                }
                ScanState::Payload(kind) => match b {
                    0x07 => {
                        if let Some(ev) = self.dispatch_payload(kind) {
                            events.push(ev);
                        }
                        self.payload.clear();
                        self.state = ScanState::Ground;
                    }
                    0x1b => {
                        self.state = ScanState::PayloadEsc(kind);
                    }
                    _ => {
                        if self.payload.len() >= MAX_OSC_RECOVERY_PAYLOAD_LEN {
                            self.payload.clear();
                            self.state = ScanState::Ground;
                        } else {
                            self.payload.push(b);
                        }
                    }
                },
                ScanState::PayloadEsc(kind) => match b {
                    b'\\' => {
                        if let Some(ev) = self.dispatch_payload(kind) {
                            events.push(ev);
                        }
                        self.payload.clear();
                        self.state = ScanState::Ground;
                    }
                    b']' => {
                        // Unclosed payload interrupted by a fresh OSC introducer (`ESC ]`).
                        self.payload.clear();
                        self.state = ScanState::OscStart;
                    }
                    0x1b => {
                        self.payload.clear();
                        self.state = ScanState::Esc;
                    }
                    _ => {
                        self.payload.clear();
                        self.state = ScanState::Ground;
                    }
                },
            }
        }

        events
    }

    fn dispatch_payload(&self, kind: OscKind) -> Option<OscRecoveryEvent> {
        match kind {
            OscKind::Osc7 => parse_osc7_payload(&self.payload, self.local_hostname.as_deref())
                .map(OscRecoveryEvent::Cwd),
            OscKind::Osc7577 => {
                parse_osc7577_payload(&self.payload, self.local_hostname.as_deref())
            }
        }
    }
}

/// Parses an OSC 7 payload (`file://[host]/<percent-encoded-path>`) into a clean local absolute
/// path. Rejects non-local hosts, relative paths, control characters, NUL bytes, and invalid UTF-8.
pub fn parse_osc7_payload(raw: &[u8], local_hostname: Option<&str>) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?.trim();
    parse_file_uri_path(text, local_hostname)
}

fn parse_file_uri_path(text: &str, local_hostname: Option<&str>) -> Option<String> {
    if text.len() < 8 {
        return None;
    }
    let prefix = &text[..7];
    if !prefix.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &text[7..];
    let slash_idx = rest.find('/')?;
    let host = &rest[..slash_idx];
    if !is_local_osc7_host(host, local_hostname) {
        return None;
    }
    let encoded_path = &rest[slash_idx..];
    let decoded = percent_decode_path(encoded_path)?;
    normalize_clean_abs_path(&decoded)
}

fn is_local_osc7_host(host: &str, local_hostname: Option<&str>) -> bool {
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Some(local) = local_hostname.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if host.eq_ignore_ascii_case(local) {
        return true;
    }
    // macOS hostnames often omit or include `.local` depending on shell prompt helper.
    strip_dot_local(host).eq_ignore_ascii_case(strip_dot_local(local))
}

fn strip_dot_local(s: &str) -> &str {
    s.strip_suffix(".local")
        .or_else(|| s.strip_suffix(".LOCAL"))
        .unwrap_or(s)
}

/// Percent-decodes a URI path component into UTF-8, rejecting NUL bytes and ASCII control chars.
pub fn percent_decode_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            let decoded_byte = (hi << 4) | lo;
            if decoded_byte == 0 || decoded_byte < 0x20 || decoded_byte == 0x7f {
                return None;
            }
            out.push(decoded_byte);
            i += 3;
        } else {
            let b = bytes[i];
            if b == 0 || b < 0x20 || b == 0x7f {
                return None;
            }
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn normalize_clean_abs_path(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    if path.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        Some("/".to_owned())
    } else {
        Some(trimmed.to_owned())
    }
}

/// Parses an OSC 7577 payload slice (without introducer or terminator) into an [`OscRecoveryEvent`].
pub fn parse_osc7577_payload(raw: &[u8], local_hostname: Option<&str>) -> Option<OscRecoveryEvent> {
    let text = std::str::from_utf8(raw).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut clear = false;
    let mut cwd: Option<String> = None;
    let mut argv: Option<Vec<String>> = None;
    let mut resume_cmd: Option<String> = None;
    let mut agent: Option<String> = None;
    let mut session_hash: Option<String> = None;
    let mut preserve_hint: Option<bool> = None;
    let mut pid: Option<u32> = None;
    let mut time: Option<u64> = None;
    let mut mac: Option<String> = None;
    let mut body_segments: Vec<&str> = Vec::new();

    let bytes = trimmed.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;

    while pos < len {
        while pos < len && matches!(bytes[pos], b';' | b':') {
            pos += 1;
        }
        if pos >= len {
            break;
        }

        // Find the next `=` to identify the key name first.
        let mut key_end = pos;
        while key_end < len && !matches!(bytes[key_end], b'=' | b';' | b':') {
            key_end += 1;
        }
        if key_end >= len || bytes[key_end] != b'=' {
            // Skip malformed segment without `=`.
            pos = if key_end < len { key_end + 1 } else { len };
            continue;
        }

        let key = trimmed[pos..key_end].trim();
        let val_start = key_end + 1;

        // Free-text fields (`resume=`, `cmd=`, `cwd=`) may legitimately contain `:` (e.g. `file://`
        // or paths/arguments with colons) or even `;` (e.g., an injected shell command that MUST
        // reach our trust validator intact rather than being silently truncated!).
        let val_end = if key.eq_ignore_ascii_case("resume")
            || key.eq_ignore_ascii_case("cmd")
            || key.eq_ignore_ascii_case("cwd")
        {
            find_osc7577_field_end(trimmed, val_start)
        } else {
            let mut d = val_start;
            while d < len && !matches!(bytes[d], b';' | b':') {
                d += 1;
            }
            d
        };

        let raw_segment = &trimmed[pos..val_end];
        let value = trimmed[val_start..val_end].trim();

        if key.eq_ignore_ascii_case("mac") {
            if !value.is_empty() {
                mac = Some(value.to_ascii_lowercase());
            }
        } else {
            body_segments.push(raw_segment);
            if key.eq_ignore_ascii_case("clear") {
                if parse_bool_flag(value) == Some(true) {
                    clear = true;
                }
            } else if key.eq_ignore_ascii_case("cwd") {
                if !value.is_empty() {
                    let parsed_cwd =
                        if value.len() >= 7 && value[..7].eq_ignore_ascii_case("file://") {
                            parse_file_uri_path(value, local_hostname)
                        } else if value.contains('%') {
                            percent_decode_path(value).and_then(|p| normalize_clean_abs_path(&p))
                        } else {
                            normalize_clean_abs_path(value)
                        };
                    if parsed_cwd.is_some() {
                        cwd = parsed_cwd;
                    }
                }
            } else if key.eq_ignore_ascii_case("argv") {
                if !value.is_empty() {
                    argv = decode_osc7577_argv(value);
                }
            } else if key.eq_ignore_ascii_case("resume") || key.eq_ignore_ascii_case("cmd") {
                if !value.is_empty() {
                    resume_cmd = Some(value.to_owned());
                }
            } else if key.eq_ignore_ascii_case("agent") {
                if !value.is_empty() {
                    agent = Some(value.to_owned());
                }
            } else if key.eq_ignore_ascii_case("session_hash")
                || key.eq_ignore_ascii_case("session")
                || key.eq_ignore_ascii_case("sid")
            {
                if !value.is_empty() {
                    session_hash = Some(value.to_owned());
                }
            } else if key.eq_ignore_ascii_case("preserve") {
                preserve_hint = parse_bool_flag(value);
            } else if key.eq_ignore_ascii_case("pid") {
                pid = value.parse::<u32>().ok();
            } else if key.eq_ignore_ascii_case("time") {
                time = value.parse::<u64>().ok();
            }
        }

        pos = if val_end < len { val_end + 1 } else { len };
    }

    if clear {
        return Some(OscRecoveryEvent::Clear);
    }

    let has_any = cwd.is_some()
        || argv.is_some()
        || resume_cmd.is_some()
        || agent.is_some()
        || session_hash.is_some()
        || preserve_hint.is_some();
    if !has_any {
        return None;
    }

    Some(OscRecoveryEvent::Resume(Osc7577Update {
        cwd,
        argv,
        resume_cmd,
        agent,
        session_hash,
        preserve_hint,
        pid,
        time,
        mac,
        body_without_mac: body_segments.join(";"),
    }))
}

fn find_osc7577_field_end(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if matches!(bytes[i], b';' | b':') {
            let rest = &s[i + 1..];
            if starts_with_osc7577_key(rest) {
                return i;
            }
        }
        i += 1;
    }
    bytes.len()
}

fn starts_with_osc7577_key(rest: &str) -> bool {
    const KNOWN_KEYS: [&str; 12] = [
        "cwd=",
        "argv=",
        "resume=",
        "cmd=",
        "agent=",
        "session_hash=",
        "session=",
        "sid=",
        "preserve=",
        "clear=",
        "pid=",
        "time=",
    ];
    let mac_match =
        rest.len() >= 4 && rest.is_char_boundary(4) && rest[..4].eq_ignore_ascii_case("mac=");
    if mac_match {
        return true;
    }
    KNOWN_KEYS.iter().any(|prefix| {
        rest.len() >= prefix.len()
            && rest.is_char_boundary(prefix.len())
            && rest[..prefix.len()].eq_ignore_ascii_case(prefix)
    })
}

fn parse_bool_flag(raw: &str) -> Option<bool> {
    if raw.eq_ignore_ascii_case("1")
        || raw.eq_ignore_ascii_case("true")
        || raw.eq_ignore_ascii_case("yes")
        || raw.eq_ignore_ascii_case("on")
    {
        Some(true)
    } else if raw.eq_ignore_ascii_case("0")
        || raw.eq_ignore_ascii_case("false")
        || raw.eq_ignore_ascii_case("no")
        || raw.eq_ignore_ascii_case("off")
    {
        Some(false)
    } else {
        None
    }
}

/// Decodes OSC 7577 base64 `argv=` payloads supporting either a UTF-8 JSON string array
/// (`["claude","--resume","abc"]`) or NUL-separated arguments (`claude\0--resume\0abc`).
pub fn decode_osc7577_argv(encoded: &str) -> Option<Vec<String>> {
    let raw = decode_base64(encoded)?;
    if raw.is_empty() {
        return None;
    }
    if raw[0] == b'[' {
        let parsed: Vec<String> = serde_json::from_slice(&raw).ok()?;
        if parsed.is_empty() || parsed.iter().any(|s| s.is_empty()) {
            return None;
        }
        return Some(parsed);
    }
    let mut args = Vec::new();
    for slice in raw.split(|&b| b == 0) {
        if slice.is_empty() {
            continue;
        }
        let s = std::str::from_utf8(slice).ok()?;
        args.push(s.to_owned());
    }
    if args.is_empty() { None } else { Some(args) }
}

/// Generates a per-session 256-bit random hex secret token for `OSC7577_TOKEN`.
pub fn generate_osc7577_token() -> String {
    let mut buf = [0u8; 32];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom")
        && f.read_exact(&mut buf).is_ok()
    {
        return hex_encode(&buf);
    }
    let seq = TOKEN_FALLBACK_SEQ.fetch_add(1, Ordering::Relaxed);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seed = format!("wells-osc7577-{}-{}-{}", std::process::id(), now, seq);
    sha256_hex(seed.as_bytes())
}

/// Computes the canonical SHA-256 MAC for an OSC 7577 payload body bound to `token`.
pub fn compute_osc7577_mac(token: &str, body_without_mac: &str) -> String {
    let mut input = Vec::with_capacity(token.len() + 1 + body_without_mac.len());
    input.extend_from_slice(token.as_bytes());
    input.push(b':');
    input.extend_from_slice(body_without_mac.as_bytes());
    sha256_hex(&input)
}

/// Verifies an OSC 7577 `mac=` hex digest against the session's secret `OSC7577_TOKEN` using
/// constant-time comparison. Accepts `SHA256(token + ":" + body)`, `SHA256(body + ":" + token)`,
/// and `SHA256(body + token)` for ecosystem interoperability.
pub fn verify_osc7577_mac(token: &str, body_without_mac: &str, candidate_mac: &str) -> bool {
    if token.is_empty() || candidate_mac.len() != 64 {
        return false;
    }
    let candidate_lower = candidate_mac.to_ascii_lowercase();
    let expected_variants = [
        compute_osc7577_mac(token, body_without_mac),
        sha256_hex(format!("{body_without_mac}:{token}").as_bytes()),
        sha256_hex(format!("{body_without_mac}{token}").as_bytes()),
    ];
    expected_variants
        .iter()
        .any(|expected| constant_time_eq(expected.as_bytes(), candidate_lower.as_bytes()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn current_local_hostname() -> Option<String> {
    let mut buf = [0_i8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr(), buf.len()) };
    if rc != 0 {
        return None;
    }
    buf[buf.len() - 1] = 0;
    let cstr = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
    let host = cstr.to_string_lossy().trim().to_owned();
    if host.is_empty() { None } else { Some(host) }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decodes standard or URL-safe Base64 (with or without `=` padding).
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let cleaned = input.trim();
    if cleaned.is_empty() {
        return Some(Vec::new());
    }
    let mut vals: Vec<u8> = Vec::with_capacity(cleaned.len());
    let mut pad = 0usize;
    for &b in cleaned.as_bytes() {
        if b == b'=' {
            pad += 1;
            if pad > 2 {
                return None;
            }
            continue;
        }
        if pad > 0 {
            return None;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if vals.len() % 4 == 1 {
        return None;
    }

    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let mut i = 0usize;
    while i + 4 <= vals.len() {
        let n = ((vals[i] as u32) << 18)
            | ((vals[i + 1] as u32) << 12)
            | ((vals[i + 2] as u32) << 6)
            | (vals[i + 3] as u32);
        out.push((n >> 16) as u8);
        out.push(((n >> 8) & 0xff) as u8);
        out.push((n & 0xff) as u8);
        i += 4;
    }
    let rem = vals.len() - i;
    if rem == 2 {
        let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12);
        out.push((n >> 16) as u8);
    } else if rem == 3 {
        let n =
            ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12) | ((vals[i + 2] as u32) << 6);
        out.push((n >> 16) as u8);
        out.push(((n >> 8) & 0xff) as u8);
    }
    Some(out)
}

/// Encodes raw bytes as standard Base64 (used in tests and OSC 7577 tooling).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push('=');
    }
    out
}

/// Incremental pure-Rust RFC 6234 SHA-256 hasher (zero external dependencies, O(1) memory).
#[derive(Debug, Clone)]
pub struct Sha256Hasher {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_bytes: u64,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    /// Creates a new SHA-256 hasher initialized to the standard IV.
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0u8; 64],
            block_len: 0,
            total_bytes: 0,
        }
    }

    /// Feeds `data` into the SHA-256 state.
    pub fn update(&mut self, mut data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);

        if self.block_len > 0 {
            let need = 64 - self.block_len;
            let take = need.min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == 64 {
                let blk = self.block;
                Self::compress(&mut self.state, &blk);
                self.block_len = 0;
            }
        }

        let (chunks, remainder) = data.as_chunks::<64>();
        for chunk in chunks {
            Self::compress(&mut self.state, chunk);
        }

        if !remainder.is_empty() {
            self.block[..remainder.len()].copy_from_slice(remainder);
            self.block_len = remainder.len();
        }
    }

    /// Finalizes the digest and returns the 32-byte SHA-256 output.
    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;

        if self.block_len > 56 {
            self.block[self.block_len..].fill(0);
            let blk = self.block;
            Self::compress(&mut self.state, &blk);
            self.block_len = 0;
        }
        self.block[self.block_len..56].fill(0);
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let blk = self.block;
        Self::compress(&mut self.state, &blk);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    /// Finalizes the digest and returns lowercase 64-character hex.
    pub fn finalize_hex(self) -> String {
        hex_encode(&self.finalize())
    }

    fn compress(h: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for (&k, &word) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
}

/// Computes an RFC 6234 SHA-256 digest with zero external dependencies.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize()
}

/// Computes lowercase hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&sha256(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_byte_by_byte(bytes: &[u8], host: Option<&str>) -> Vec<OscRecoveryEvent> {
        let mut scanner = OscRecoveryScanner::with_local_hostname(host.map(str::to_owned));
        let mut out = Vec::new();
        for b in bytes {
            out.extend(scanner.feed(std::slice::from_ref(b)));
        }
        out
    }

    #[test]
    fn sha256_matches_nist_test_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn osc7_parses_bel_st_percent_encoding_utf8_and_1_byte_splits() {
        let stream = concat!(
            "prompt ",
            "\x1b]7;file://my-mac.local/Users/dev/my%20project/%E4%B8%AD%E6%96%87/\x07",
            "more text ",
            "\x1b]7;file:///tmp/work\x1b\\",
            "\x1b]7;file://localhost/\x07",
            // Remote host must be rejected so SSH doesn't corrupt local last_cwd:
            "\x1b]7;file://remote.example.com/etc\x07",
            // Other OSC sequences (7501, 0) must be ignored cleanly:
            "\x1b]7501;state=working\x1b\\",
            "\x1b]0;Window Title\x07",
        )
        .as_bytes();

        let expected = vec![
            OscRecoveryEvent::Cwd("/Users/dev/my project/中文".into()),
            OscRecoveryEvent::Cwd("/tmp/work".into()),
            OscRecoveryEvent::Cwd("/".into()),
        ];

        let mut single = OscRecoveryScanner::with_local_hostname(Some("my-mac".into()));
        assert_eq!(single.feed(stream), expected);
        assert_eq!(feed_byte_by_byte(stream, Some("my-mac")), expected);
    }

    #[test]
    fn osc7_rejects_malformed_and_control_char_paths() {
        let bad: &[&[u8]] = &[
            b"",
            b"http://localhost/tmp",
            b"file://localhost",
            b"file://remote-host/tmp",
            b"file:///tmp/bad%00path",
            b"file:///tmp/bad%0Apath",
            b"file:///tmp/bad%ZZpath",
            b"file:///tmp/trunc%",
        ];
        for raw in bad {
            assert_eq!(
                parse_osc7_payload(raw, Some("local-mac")),
                None,
                "expected None for {:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }

    #[test]
    fn osc7577_parses_kv_argv_mac_clear_and_1_byte_splits() {
        let token = "deadbeef0123456789abcdef";
        let argv_json = encode_base64(br#"["claude","--resume","sess_99"]"#);
        let body = format!("pid=42;time=1700000;cwd=/tmp/app;argv={argv_json}");
        let mac = compute_osc7577_mac(token, &body);

        let stream = format!(
            "\x1b]7577;{body};mac={mac}\x1b\\\
             \x1b]7577;cwd=/tmp/sub:agent=codex:session_hash=thr_88:preserve=true\x07\
             \x1b]7577;clear=1\x1b\\"
        );

        let mut single = OscRecoveryScanner::with_local_hostname(Some("mac".into()));
        let events = single.feed(stream.as_bytes());
        assert_eq!(events.len(), 3);
        assert_eq!(feed_byte_by_byte(stream.as_bytes(), Some("mac")), events);

        match &events[0] {
            OscRecoveryEvent::Resume(u) => {
                assert_eq!(u.pid, Some(42));
                assert_eq!(u.time, Some(1_700_000));
                assert_eq!(u.cwd.as_deref(), Some("/tmp/app"));
                assert_eq!(
                    u.argv.as_deref(),
                    Some(&["claude".into(), "--resume".into(), "sess_99".into()][..])
                );
                assert!(verify_osc7577_mac(
                    token,
                    &u.body_without_mac,
                    u.mac.as_deref().expect("mac")
                ));
                assert!(!verify_osc7577_mac(
                    "wrong-token",
                    &u.body_without_mac,
                    u.mac.as_deref().expect("mac")
                ));
            }
            other => panic!("expected Resume, got {other:?}"),
        }

        match &events[1] {
            OscRecoveryEvent::Resume(u) => {
                assert_eq!(u.cwd.as_deref(), Some("/tmp/sub"));
                assert_eq!(u.agent.as_deref(), Some("codex"));
                assert_eq!(u.session_hash.as_deref(), Some("thr_88"));
                assert_eq!(u.preserve_hint, Some(true));
            }
            other => panic!("expected Resume, got {other:?}"),
        }

        assert_eq!(events[2], OscRecoveryEvent::Clear);
    }

    #[test]
    fn osc7577_preserves_injected_semicolons_in_cmd_for_validator_to_reject() {
        let raw = b"cwd=/tmp/app;cmd=claude --resume abc; rm -rf /;agent=claude";
        let ev = parse_osc7577_payload(raw, Some("mac")).expect("parsed");
        match ev {
            OscRecoveryEvent::Resume(u) => {
                assert_eq!(u.cwd.as_deref(), Some("/tmp/app"));
                assert_eq!(
                    u.resume_cmd.as_deref(),
                    Some("claude --resume abc; rm -rf /")
                );
                assert_eq!(u.agent.as_deref(), Some("claude"));
            }
            other => panic!("expected Resume, got {other:?}"),
        }
    }

    #[test]
    fn osc_recovery_scanner_caps_oversized_payload_and_recovers() {
        let mut oversized = Vec::new();
        oversized.extend_from_slice(b"\x1b]7577;cwd=/");
        oversized.extend(std::iter::repeat_n(b'a', MAX_OSC_RECOVERY_PAYLOAD_LEN * 2));
        oversized.push(0x07);
        oversized.extend_from_slice(b"\x1b]7;file:///tmp/recovered\x1b\\");

        let mut scanner = OscRecoveryScanner::with_local_hostname(Some("mac".into()));
        let events = scanner.feed(&oversized);
        assert!(scanner.payload.capacity() <= MAX_OSC_RECOVERY_PAYLOAD_LEN * 2);
        assert_eq!(events, vec![OscRecoveryEvent::Cwd("/tmp/recovered".into())]);
        assert_eq!(feed_byte_by_byte(&oversized, Some("mac")), events);
    }

    #[test]
    fn base64_nul_separated_argv_decodes_cleanly() {
        let encoded = encode_base64(b"codex\0resume\0thr_abc123\0");
        assert_eq!(
            decode_osc7577_argv(&encoded),
            Some(vec!["codex".into(), "resume".into(), "thr_abc123".into()])
        );
        assert_eq!(decode_osc7577_argv("!!!not-base64!!!"), None);
    }

    #[test]
    fn streaming_sha256_matches_standard_vectors_and_arbitrary_chunking() {
        // RFC 6234 / NIST FIPS 180-4 test vectors.
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 56-byte boundary (triggers second padding block) and 64-byte exact block.
        let payload: Vec<u8> = (0..1027u32)
            .map(|i| (i.wrapping_mul(31) & 0xff) as u8)
            .collect();
        let expected = sha256_hex(&payload);
        for chunk_size in [1usize, 3, 7, 55, 56, 63, 64, 65, 128, 257] {
            let mut hasher = Sha256Hasher::new();
            for chunk in payload.chunks(chunk_size) {
                hasher.update(chunk);
            }
            assert_eq!(hasher.finalize_hex(), expected, "chunk_size={chunk_size}");
        }
    }
}

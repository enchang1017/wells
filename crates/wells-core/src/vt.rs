//! Pure-Rust VT100 terminal screen engine and bounded raw byte ring buffer.
//!
//! Wraps [`vt100::Parser`] with configurable scrollback alongside a parallel bounded
//! [`RawRingBuffer`] so sessions can serve clean rendered plain-text reads (`session.read`),
//! raw byte inspection (`--raw`), synchronized resizes (`session.resize`), and ANSI-formatted
//! screen snapshots (`session.attach`).

use std::collections::VecDeque;

/// Default scrollback history depth (in lines) retained per session.
pub const DEFAULT_SCROLLBACK_LINES: usize = 5_000;

/// Default capacity (in bytes) of each session's raw PTY output ring buffer (256 KiB).
pub const RAW_RING_BUFFER_CAPACITY: usize = 256 * 1024;

/// Internal scrollback window configured on `vt100::Parser` for harvesting newly scrolled rows
/// without ever exceeding `vt100` 0.15's safe `scrollback_offset <= viewport_rows` read bound.
const PARSER_SCROLLBACK_WINDOW: usize = 1024;

/// Bounded FIFO ring buffer storing raw PTY output bytes for a session.
#[derive(Debug, Clone)]
pub struct RawRingBuffer {
    buf: VecDeque<u8>,
    capacity: usize,
    truncated: bool,
}

impl RawRingBuffer {
    /// Creates a new empty ring buffer with the specified maximum byte capacity.
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(capacity.min(64 * 1024)),
            capacity,
            truncated: false,
        }
    }

    /// Appends `bytes` to the buffer, evicting oldest bytes if capacity would be exceeded.
    pub fn push(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.capacity == 0 {
            self.truncated = true;
            return;
        }
        if bytes.len() >= self.capacity {
            self.buf.clear();
            let start = bytes.len() - self.capacity;
            self.buf.extend(&bytes[start..]);
            self.truncated = true;
            return;
        }

        let new_len = self.buf.len() + bytes.len();
        if new_len > self.capacity {
            let to_drop = new_len - self.capacity;
            self.buf.drain(..to_drop);
            self.truncated = true;
        }
        self.buf.extend(bytes);
    }

    /// Returns a contiguous copy of the buffered bytes along with whether older bytes were dropped.
    pub fn snapshot(&self) -> (Vec<u8>, bool) {
        let mut out = Vec::with_capacity(self.buf.len());
        let (front, back) = self.buf.as_slices();
        out.extend_from_slice(front);
        out.extend_from_slice(back);
        (out, self.truncated)
    }

    /// Returns the number of bytes currently buffered.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Returns `true` if the buffer contains no bytes.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Returns `true` if older bytes have been evicted due to capacity limits.
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Returns the maximum byte capacity of the ring buffer.
    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

/// Pure-Rust VT100 screen engine combining a `vt100::Parser` with bounded scrollback history
/// and a parallel raw byte ring buffer.
pub struct TerminalScreen {
    parser: vt100::Parser,
    raw: RawRingBuffer,
    scrollback_len: usize,
    scrollback_history: VecDeque<String>,
    scrollback_truncated: bool,
    in_escape: bool,
}

impl TerminalScreen {
    /// Creates a new [`TerminalScreen`] with default scrollback (5,000 lines) and raw ring buffer
    /// capacity (256 KiB).
    pub fn new(cols: u16, rows: u16) -> Self {
        Self::with_config(
            cols,
            rows,
            DEFAULT_SCROLLBACK_LINES,
            RAW_RING_BUFFER_CAPACITY,
        )
    }

    /// Creates a new [`TerminalScreen`] with custom scrollback depth and raw ring buffer capacity.
    pub fn with_config(cols: u16, rows: u16, scrollback_len: usize, raw_capacity: usize) -> Self {
        let safe_rows = rows.max(1);
        let safe_cols = cols.max(1);
        let parser_sb = if scrollback_len == 0 {
            0
        } else {
            PARSER_SCROLLBACK_WINDOW
        };
        Self {
            parser: vt100::Parser::new(safe_rows, safe_cols, parser_sb),
            raw: RawRingBuffer::new(raw_capacity),
            scrollback_len,
            scrollback_history: VecDeque::with_capacity(scrollback_len.min(256)),
            scrollback_truncated: false,
            in_escape: false,
        }
    }

    /// Feeds raw PTY output bytes into both the VT100 parser and the raw ring buffer.
    pub fn process(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.raw.push(bytes);

        if self.scrollback_len == 0 {
            self.parser.process(bytes);
            return;
        }

        let (rows, cols) = self.parser.screen().size();
        // Leave a 1-row safety margin for a line-wrap carried over from a prior chunk so each
        // subchunk never scrolls more than `rows` lines (keeping `vt100` 0.15 `visible_rows()`
        // strictly within `scrollback_offset <= rows`).
        let max_scroll_per_chunk = usize::from(rows)
            .saturating_sub(1)
            .clamp(1, PARSER_SCROLLBACK_WINDOW / 2);
        let cols_usize = usize::from(cols).max(1);

        let mut start = 0usize;
        let mut scroll_est = 0usize;
        let mut col_bytes = 0usize;

        for (i, &b) in bytes.iter().enumerate() {
            if b == 0x1b {
                self.in_escape = true;
            } else if self.in_escape && matches!(b, b'D' | b'E' | b'S' | b'h' | b'l') {
                // Flush pending lines before executing a potential multi-line scroll (CSI S /
                // IND / NEL) or alternate-screen toggle so each subchunk stays bounded.
                if start < i && scroll_est > 0 {
                    self.process_subchunk(&bytes[start..i]);
                    start = i;
                }
                self.process_subchunk(&bytes[start..=i]);
                start = i + 1;
                scroll_est = 0;
                col_bytes = 0;
                self.in_escape = false;
                continue;
            } else if self.in_escape && (0x40..=0x7e).contains(&b) && b != b'[' && b != b']' {
                self.in_escape = false;
            }

            if matches!(b, b'\n' | 0x0b | 0x0c) {
                scroll_est += 1;
                col_bytes = 0;
            } else if b >= 0x20 {
                col_bytes += 1;
                if col_bytes >= cols_usize {
                    col_bytes = 0;
                    scroll_est += 1;
                }
            }

            if scroll_est >= max_scroll_per_chunk {
                self.process_subchunk(&bytes[start..=i]);
                start = i + 1;
                scroll_est = 0;
                col_bytes = 0;
            }
        }

        if start < bytes.len() {
            self.process_subchunk(&bytes[start..]);
        }
    }

    fn process_subchunk(&mut self, subchunk: &[u8]) {
        if subchunk.is_empty() {
            return;
        }

        let was_alt = self.parser.screen().alternate_screen();
        let had_sb = if was_alt {
            false
        } else {
            // Setting `scrollback_offset = 1` before processing causes `vt100` to increment
            // `scrollback_offset` by 1 for every row scrolled off the top, giving us the exact
            // delta even after the parser's internal scrollback window is full.
            self.parser.set_scrollback(1);
            self.parser.screen().scrollback() == 1
        };

        self.parser.process(subchunk);

        let is_alt = self.parser.screen().alternate_screen();
        if !was_alt && !is_alt {
            let scrolled = if had_sb {
                self.parser.screen().scrollback().saturating_sub(1)
            } else {
                self.parser.set_scrollback(usize::MAX);
                self.parser.screen().scrollback()
            };

            if scrolled > 0 {
                let (rows, cols) = self.parser.screen().size();
                let safe_take = scrolled.min(usize::from(rows));
                if scrolled > safe_take {
                    self.scrollback_truncated = true;
                }
                self.parser.set_scrollback(safe_take);
                let newly_scrolled: Vec<String> =
                    self.parser.screen().rows(0, cols).take(safe_take).collect();
                for line in newly_scrolled {
                    if self.scrollback_history.len() >= self.scrollback_len {
                        self.scrollback_history.pop_front();
                        self.scrollback_truncated = true;
                    }
                    self.scrollback_history.push_back(line);
                }
            }
        }

        // Always restore live viewport (`scrollback == 0`).
        self.parser.set_scrollback(0);
    }

    /// Resizes the VT100 viewport to `(cols, rows)`.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.parser.set_size(rows.max(1), cols.max(1));
    }

    /// Returns the current terminal width in columns.
    pub fn cols(&self) -> u16 {
        self.parser.screen().size().1
    }

    /// Returns the current terminal height in rows.
    pub fn rows(&self) -> u16 {
        self.parser.screen().size().0
    }

    /// Returns the zero-based cursor position `(row, col)`.
    pub fn cursor_position(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    /// Returns `true` if the terminal cursor is currently hidden.
    pub fn hide_cursor(&self) -> bool {
        self.parser.screen().hide_cursor()
    }

    /// Returns `true` when the running program has enabled bracketed paste mode (`DECSET 2004`).
    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    /// Returns the rendered text of the row above the cursor and the cursor row.
    pub fn cursor_rows(&self) -> (String, String) {
        let screen = self.parser.screen();
        let (row, _) = screen.cursor_position();
        let cols = screen.size().1;
        let mut rows = screen
            .rows(0, cols)
            .skip(usize::from(row.saturating_sub(1)));
        let first = rows.next().unwrap_or_default();
        if row == 0 {
            return (String::new(), first);
        }
        (first, rows.next().unwrap_or_default())
    }

    /// Returns a reference to the underlying bounded raw byte ring buffer.
    pub fn raw_buffer(&self) -> &RawRingBuffer {
        &self.raw
    }

    /// Extracts rendered plain text across both scrollback history and the active viewport.
    ///
    /// Trailing empty rows in the active viewport are trimmed while internal blank lines are
    /// preserved. When `max_lines` is `Some(n)`, only the trailing `n` lines are returned.
    ///
    /// Returns `(content, line_count, truncated)`.
    pub fn read_plain(&mut self, max_lines: Option<usize>) -> (String, usize, bool) {
        self.parser.set_scrollback(0);
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        if rows == 0 || cols == 0 {
            return (String::new(), 0, false);
        }

        let mut all_lines = Vec::with_capacity(self.scrollback_history.len() + usize::from(rows));
        if !screen.alternate_screen() {
            all_lines.extend(self.scrollback_history.iter().cloned());
        }
        all_lines.extend(screen.rows(0, cols));

        // Trim trailing empty viewport lines while preserving meaningful content and internal gaps.
        while all_lines.last().is_some_and(String::is_empty) {
            all_lines.pop();
        }

        let history_truncated = !screen.alternate_screen() && self.scrollback_truncated;
        match max_lines {
            Some(0) => (String::new(), 0, history_truncated || !all_lines.is_empty()),
            Some(limit) if all_lines.len() > limit => {
                let start = all_lines.len() - limit;
                let slice = &all_lines[start..];
                (slice.join("\n"), slice.len(), true)
            }
            _ => {
                let count = all_lines.len();
                (all_lines.join("\n"), count, history_truncated)
            }
        }
    }

    /// Reads lossy UTF-8 output from the raw ring buffer, preserving ANSI and OSC sequences.
    ///
    /// Returns `(content, line_count, truncated)`.
    pub fn read_raw(&self, max_lines: Option<usize>) -> (String, usize, bool) {
        let (bytes, ring_truncated) = self.raw.snapshot();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        match max_lines {
            Some(limit) => {
                let (sliced, line_count, sliced_truncated) = tail_raw_lines(&text, limit);
                (sliced, line_count, ring_truncated || sliced_truncated)
            }
            None => {
                let line_count = text.lines().count();
                (text, line_count, ring_truncated)
            }
        }
    }

    /// Returns ANSI-formatted screen restoration bytes including active terminal modes
    /// (alternate screen, mouse tracking protocol/encoding, bracketed paste, application
    /// cursor/keypad) so attaching clients immediately match the live TUI state.
    pub fn formatted_snapshot(&self) -> Vec<u8> {
        let screen = self.parser.screen();
        let contents = screen.contents_formatted();
        let input_modes = screen.input_mode_formatted();
        let alt_prefix: &[u8] = if screen.alternate_screen() {
            b"\x1b[?1049h"
        } else {
            b""
        };
        let mut out = Vec::with_capacity(alt_prefix.len() + contents.len() + input_modes.len());
        out.extend_from_slice(alt_prefix);
        out.extend_from_slice(&contents);
        out.extend_from_slice(&input_modes);
        out
    }
}

fn tail_raw_lines(text: &str, max_lines: usize) -> (String, usize, bool) {
    if max_lines == 0 {
        return (String::new(), 0, !text.is_empty());
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max_lines {
        (text.to_owned(), lines.len(), false)
    } else {
        let start = lines.len() - max_lines;
        let mut out = lines[start..].join("\n");
        if text.ends_with('\n') {
            out.push('\n');
        }
        (out, max_lines, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_ring_buffer_bounds_capacity_and_tracks_truncation() {
        let mut ring = RawRingBuffer::new(8);
        assert!(ring.is_empty());
        assert!(!ring.is_truncated());
        assert_eq!(ring.capacity(), 8);

        ring.push(b"hello");
        assert_eq!(ring.len(), 5);
        assert_eq!(ring.snapshot(), (b"hello".to_vec(), false));

        ring.push(b"world!");
        assert_eq!(ring.len(), 8);
        assert_eq!(ring.snapshot(), (b"loworld!".to_vec(), true));

        // Pushing a chunk larger than capacity retains the trailing `capacity` bytes.
        ring.push(b"0123456789abcdef");
        assert_eq!(ring.snapshot(), (b"89abcdef".to_vec(), true));
    }

    #[test]
    fn raw_ring_buffer_zero_capacity_and_empty_pushes() {
        let mut ring = RawRingBuffer::new(0);
        ring.push(b"");
        assert!(!ring.is_truncated());
        ring.push(b"abc");
        assert!(ring.is_empty());
        assert!(ring.is_truncated());
        assert_eq!(ring.snapshot(), (Vec::new(), true));
    }

    #[test]
    fn ansi_colors_bold_osc_and_cursor_overwrites_render_cleanly_in_plain_but_preserved_in_raw() {
        let mut screen = TerminalScreen::new(80, 10);
        // Emit ANSI color/bold, OSC 7501 status sequence, and carriage-return progress overwrite.
        screen.process(b"\x1b]7501;state=working:app=mock\x1b\\");
        screen.process(b"\x1b[1;32mSUCCESS\x1b[0m: build ok\r\n");
        screen.process(b"progress: 10%\rprogress: 50%\rprogress: 100%\r\n");
        screen.process(b"abcXYZ\x1b[3D123\r\n");

        let (plain, line_count, truncated) = screen.read_plain(None);
        assert!(!truncated);
        assert_eq!(line_count, 3);
        assert_eq!(plain, "SUCCESS: build ok\nprogress: 100%\nabc123");
        assert!(!plain.contains('\x1b'));
        assert!(!plain.contains("7501"));

        let (raw, raw_lines, raw_truncated) = screen.read_raw(None);
        assert!(!raw_truncated);
        assert_eq!(raw_lines, 3);
        assert!(raw.contains("\x1b[1;32mSUCCESS\x1b[0m"));
        assert!(raw.contains("\x1b]7501;state=working:app=mock\x1b\\"));
        assert!(raw.contains("progress: 10%"));
    }

    #[test]
    fn wide_utf8_characters_and_internal_spaces_render_cleanly() {
        let mut screen = TerminalScreen::new(80, 10);
        screen.process("你好   world\r\n日本語テスト\r\n".as_bytes());
        let (plain, count, truncated) = screen.read_plain(None);
        assert!(!truncated);
        assert_eq!(count, 2);
        assert_eq!(plain, "你好   world\n日本語テスト");
    }

    #[test]
    fn scrollback_retention_returns_exact_lines_without_duplicates_or_gaps() {
        // Test across multiple viewport heights AND both per-line writes and single bulk bursts.
        for (rows, total_lines) in [(10_u16, 5_usize), (10, 13), (10, 20), (10, 120), (7, 50)] {
            let mut screen_stream = TerminalScreen::new(80, rows);
            let mut bulk = String::new();
            for i in 1..=total_lines {
                let line = format!("LINE_{i}\r\n");
                screen_stream.process(line.as_bytes());
                bulk.push_str(&line);
            }

            let mut screen_bulk = TerminalScreen::new(80, rows);
            screen_bulk.process(bulk.as_bytes());

            let expected_all: Vec<String> =
                (1..=total_lines).map(|i| format!("LINE_{i}")).collect();
            let expected_joined = expected_all.join("\n");

            for (label, screen) in [("stream", &mut screen_stream), ("bulk", &mut screen_bulk)] {
                let (plain_all, count_all, trunc_all) = screen.read_plain(None);
                assert!(!trunc_all, "{label} rows={rows} total={total_lines}");
                assert_eq!(
                    count_all, total_lines,
                    "{label} rows={rows} total={total_lines}"
                );
                assert_eq!(
                    plain_all, expected_joined,
                    "{label} rows={rows} total={total_lines}"
                );

                // Tail slice `max_lines = Some(20)`
                let tail_n = 20.min(total_lines);
                let (plain_tail, count_tail, trunc_tail) = screen.read_plain(Some(20));
                assert_eq!(count_tail, tail_n);
                assert_eq!(trunc_tail, total_lines > 20);
                let expected_tail: Vec<String> = ((total_lines - tail_n + 1)..=total_lines)
                    .map(|i| format!("LINE_{i}"))
                    .collect();
                assert_eq!(plain_tail, expected_tail.join("\n"));
            }
        }
    }

    #[test]
    fn scrollback_overflow_bounds_history_and_handles_10k_lines_cleanly() {
        // Small custom cap (50 lines)
        let mut screen = TerminalScreen::with_config(80, 10, 50, 256);
        for i in 1..=200 {
            screen.process(format!("ROW_{i}\r\n").as_bytes());
        }

        let (tail, count, truncated) = screen.read_plain(Some(10));
        assert!(truncated);
        assert_eq!(count, 10);
        let expected: Vec<String> = (191..=200).map(|i| format!("ROW_{i}")).collect();
        assert_eq!(tail, expected.join("\n"));

        let (all, all_count, all_truncated) = screen.read_plain(None);
        assert!(all_truncated);
        assert!(
            all_count <= 60,
            "history must stay bounded, got {all_count}"
        );
        assert!(all.ends_with("ROW_200"));
        assert!(!all.contains("ROW_1\n"));

        // Raw buffer also bounded to 256 bytes and flagged truncated.
        assert_eq!(screen.raw_buffer().len(), 256);
        assert!(screen.raw_buffer().is_truncated());
        let (_raw, _, raw_trunc) = screen.read_raw(None);
        assert!(raw_trunc);

        // Default 5,000-line scrollback with 10,000 lines in a single burst
        let mut large = TerminalScreen::new(120, 36);
        let mut burst = String::with_capacity(120_000);
        for i in 1..=10_000 {
            burst.push_str(&format!("LINE_{i}\r\n"));
        }
        large.process(burst.as_bytes());

        let (tail20, count20, trunc20) = large.read_plain(Some(20));
        assert!(trunc20);
        assert_eq!(count20, 20);
        let expected20: Vec<String> = (9_981..=10_000).map(|i| format!("LINE_{i}")).collect();
        assert_eq!(tail20, expected20.join("\n"));

        let (_, total_retained, total_trunc) = large.read_plain(None);
        assert!(total_trunc);
        assert!(total_retained <= DEFAULT_SCROLLBACK_LINES + 36);
    }

    #[test]
    fn empty_screen_internal_blank_lines_and_zero_max_lines() {
        let mut screen = TerminalScreen::new(80, 10);
        assert_eq!(screen.read_plain(None), (String::new(), 0, false));
        assert_eq!(screen.read_plain(Some(0)), (String::new(), 0, false));

        screen.process(b"first\r\n\r\nthird\r\n");
        let (plain, count, truncated) = screen.read_plain(None);
        assert!(!truncated);
        assert_eq!(count, 3);
        assert_eq!(plain, "first\n\nthird");

        assert_eq!(screen.read_plain(Some(0)), (String::new(), 0, true));
    }

    #[test]
    fn formatted_snapshot_and_resize_work_cleanly() {
        let mut screen = TerminalScreen::new(80, 24);
        assert_eq!(screen.cols(), 80);
        assert_eq!(screen.rows(), 24);

        screen.process(b"\x1b[36mhello attach\x1b[0m\r\n");
        let snapshot = screen.formatted_snapshot();
        assert!(
            !snapshot.is_empty(),
            "formatted snapshot must contain screen bytes"
        );
        let snapshot_text = String::from_utf8_lossy(&snapshot);
        assert!(snapshot_text.contains("hello attach"));

        screen.resize(120, 40);
        assert_eq!(screen.cols(), 120);
        assert_eq!(screen.rows(), 40);
        let (plain, count, _) = screen.read_plain(None);
        assert_eq!(count, 1);
        assert_eq!(plain, "hello attach");
    }

    #[test]
    fn alternate_screen_and_csi_scroll_up_do_not_corrupt_scrollback() {
        let mut screen = TerminalScreen::new(40, 5);
        for i in 1..=8 {
            screen.process(format!("MAIN_{i}\r\n").as_bytes());
        }
        // Enter alternate screen (e.g., vim/TUI) and write inside it.
        screen.process(b"\x1b[?1049hALT_VIEW\r\n");
        let (alt_plain, alt_count, _) = screen.read_plain(None);
        assert_eq!(alt_count, 1);
        assert_eq!(alt_plain, "ALT_VIEW");

        // Exit alternate screen: main history + viewport must still be intact.
        screen.process(b"\x1b[?1049l");
        let (restored, restored_count, _) = screen.read_plain(None);
        assert_eq!(restored_count, 8);
        assert_eq!(
            restored,
            "MAIN_1\nMAIN_2\nMAIN_3\nMAIN_4\nMAIN_5\nMAIN_6\nMAIN_7\nMAIN_8"
        );

        // CSI Scroll Up (`\x1b[10S`) must not panic even when exceeding viewport height.
        screen.process(b"\x1b[10S");
        screen.process(b"AFTER_SCROLL\r\n");
        let (after, _, _) = screen.read_plain(Some(1));
        assert_eq!(after, "AFTER_SCROLL");
    }

    #[test]
    fn formatted_snapshot_preserves_live_tui_modes_on_replay() {
        let mut screen = TerminalScreen::new(80, 24);
        // Simulate an interactive TUI (e.g. Claude Code) enabling alternate screen,
        // VT200/SGR mouse reporting, bracketed paste, and application cursor keys.
        screen.process(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1hTUI_ACTIVE_LINE");

        let snapshot = screen.formatted_snapshot();
        let mut replayed = vt100::Parser::new(24, 80, 0);
        replayed.process(&snapshot);

        let rs = replayed.screen();
        assert!(
            rs.alternate_screen(),
            "replayed snapshot must enter alternate screen"
        );
        assert_eq!(
            rs.mouse_protocol_mode(),
            vt100::MouseProtocolMode::PressRelease
        );
        assert_eq!(
            rs.mouse_protocol_encoding(),
            vt100::MouseProtocolEncoding::Sgr
        );
        assert!(
            rs.bracketed_paste(),
            "replayed snapshot must preserve bracketed paste"
        );
        assert!(
            rs.application_cursor(),
            "replayed snapshot must preserve application cursor mode"
        );
        assert!(rs.contents().contains("TUI_ACTIVE_LINE"));

        // Verify a normal shell stays out of alternate screen and mouse tracking.
        let mut normal = TerminalScreen::new(80, 24);
        normal.process(b"shell prompt$ ");
        let normal_snap = normal.formatted_snapshot();
        let mut normal_replayed = vt100::Parser::new(24, 80, 0);
        normal_replayed.process(&normal_snap);
        let ns = normal_replayed.screen();
        assert!(!ns.alternate_screen());
        assert_eq!(ns.mouse_protocol_mode(), vt100::MouseProtocolMode::None);
        assert_eq!(
            ns.mouse_protocol_encoding(),
            vt100::MouseProtocolEncoding::Default
        );
        assert!(!ns.bracketed_paste());
        assert!(!ns.application_cursor());
        assert!(ns.contents().contains("shell prompt$"));
    }

    #[test]
    fn cursor_rows_and_bracketed_paste_reflect_live_input_line() {
        let mut screen = TerminalScreen::new(40, 6);
        assert_eq!(screen.cursor_rows(), (String::new(), String::new()));
        assert!(!screen.bracketed_paste());
        screen.process(b"output line\r\n$ echo hi");
        assert_eq!(
            screen.cursor_rows(),
            ("output line".to_owned(), "$ echo hi".to_owned())
        );
        screen.process(b"\x1b[?2004h\r\nhi\r\n$ ");
        assert!(screen.bracketed_paste());
        assert_eq!(screen.cursor_rows(), ("hi".to_owned(), "$ ".to_owned()));
    }

    #[test]
    fn tail_raw_lines_slices_cleanly() {
        let sample = "line1\nline2\nline3\n";
        assert_eq!(tail_raw_lines(sample, 10), (sample.to_owned(), 3, false));
        assert_eq!(
            tail_raw_lines(sample, 2),
            ("line2\nline3\n".to_owned(), 2, true)
        );
        assert_eq!(tail_raw_lines(sample, 0), (String::new(), 0, true));
        assert_eq!(tail_raw_lines("", 0), (String::new(), 0, false));
    }
}

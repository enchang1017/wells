//! Pure VT100 terminal grid, ANSI/TrueColor style resolver, and keyboard byte encoder.

use std::collections::VecDeque;

use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS};

/// Scrollback history lines retained per terminal pane in `wells-app`.
pub const TERMINAL_SCROLLBACK_LINES: usize = 2_000;

/// Monospace point size used by the terminal pane. Cell fitting uses the same value.
pub const TERMINAL_FONT_PX: f32 = 12.5;
/// Line box height in logical pixels.
pub const TERMINAL_LINE_HEIGHT_PX: f32 = 17.0;
/// Monospace advance width at [`TERMINAL_FONT_PX`].
pub const TERMINAL_CELL_WIDTH_PX: f32 = 7.5;
/// Padding inside the terminal scroll viewport, on each edge.
pub const TERMINAL_PADDING_PX: f32 = 12.0;

/// Environment variable overriding the terminal primary font family.
pub const ENV_WELLS_FONT_FAMILY: &str = "WELLS_FONT_FAMILY";

/// Preferred installed monospace / Nerd Font families in priority order.
const PREFERRED_TERMINAL_FONTS: &[&str] = &[
    "JetBrainsMono Nerd Font Mono",
    "JetBrainsMono Nerd Font",
    "MesloLGS NF",
    "MesloLGS Nerd Font Mono",
    "Hack Nerd Font Mono",
    "FiraCode Nerd Font Mono",
    "CaskaydiaCove Nerd Font Mono",
    "Maple Mono NF",
    "JetBrains Mono",
];

/// Preferred installed Nerd Font families used when choosing a glyph fallback.
const PREFERRED_NERD_FONTS: &[&str] = &[
    "JetBrainsMono Nerd Font Mono",
    "JetBrainsMono Nerd Font",
    "MesloLGS NF",
    "MesloLGS Nerd Font Mono",
    "Hack Nerd Font Mono",
    "FiraCode Nerd Font Mono",
    "CaskaydiaCove Nerd Font Mono",
    "Maple Mono NF",
];

/// Default macOS fallback fonts for monospace ASCII, CJK, and emoji coverage.
const DEFAULT_FALLBACK_FONTS: &[&str] = &["Menlo", "PingFang TC", "Apple Color Emoji"];

/// Default terminal foreground color (Zed-inspired crisp off-white).
pub const DEFAULT_FG_RGB: u32 = 0xE6EDF3;
/// Default terminal background color (deep dark slate).
pub const DEFAULT_BG_RGB: u32 = 0x0D1117;
/// Cursor block background highlight color (sky blue accent).
pub const CURSOR_BG_RGB: u32 = 0x38BDF8;
/// Cursor block foreground color (high-contrast dark text).
pub const CURSOR_FG_RGB: u32 = 0x0D1117;
/// Selected terminal text background highlight color (crisp VS Code / Zed slate blue).
pub const SELECTION_BG_RGB: u32 = 0x264F78;

/// Standard 16-color ANSI palette tuned for a dark macOS terminal theme.
const ANSI_16_PALETTE: [u32; 16] = [
    0x484F58, // 0: black (bright enough on #0D1117)
    0xFF7B72, // 1: red
    0x3FB950, // 2: green
    0xD29922, // 3: yellow
    0x58A6FF, // 4: blue
    0xBC8CFF, // 5: magenta
    0x39C5CF, // 6: cyan
    0xB1BAC4, // 7: white
    0x6E7681, // 8: bright black
    0xFFA198, // 9: bright red
    0x56D364, // 10: bright green
    0xE3B341, // 11: bright yellow
    0x79C0FF, // 12: bright blue
    0xD2A8FF, // 13: bright magenta
    0x56D4DD, // 14: bright cyan
    0xF0F6FC, // 15: bright white
];

/// Terminal cell color resolved from `vt100::Color`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalColor {
    /// Inherit the theme's default foreground or background.
    Default,
    /// 8-bit xterm-256 palette index (`0..=255`).
    Indexed(u8),
    /// 24-bit TrueColor RGB triplet.
    Rgb(u8, u8, u8),
}

impl From<vt100::Color> for TerminalColor {
    fn from(color: vt100::Color) -> Self {
        match color {
            vt100::Color::Default => Self::Default,
            vt100::Color::Idx(idx) => Self::Indexed(idx),
            vt100::Color::Rgb(r, g, b) => Self::Rgb(r, g, b),
        }
    }
}

impl TerminalColor {
    /// Maps a `TerminalColor` into a packed `0xRRGGBB` foreground value.
    pub fn to_fg_rgb(self) -> u32 {
        match self {
            Self::Default => DEFAULT_FG_RGB,
            Self::Indexed(idx) => indexed_color_to_rgb(idx),
            Self::Rgb(r, g, b) => pack_rgb(r, g, b),
        }
    }

    /// Maps a `TerminalColor` into an optional packed `0xRRGGBB` background value.
    pub fn to_bg_rgb(self) -> Option<u32> {
        match self {
            Self::Default => None,
            Self::Indexed(idx) => Some(indexed_color_to_rgb(idx)),
            Self::Rgb(r, g, b) => Some(pack_rgb(r, g, b)),
        }
    }
}

/// Converts an xterm 256-color index into a `0xRRGGBB` hex integer.
pub fn indexed_color_to_rgb(idx: u8) -> u32 {
    if idx < 16 {
        return ANSI_16_PALETTE[usize::from(idx)];
    }
    if idx < 232 {
        let cube = idx - 16;
        let r = cube / 36;
        let g = (cube % 36) / 6;
        let b = cube % 6;
        let scale = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        return pack_rgb(scale(r), scale(g), scale(b));
    }
    let gray = 8 + (idx - 232) * 10;
    pack_rgb(gray, gray, gray)
}

#[inline]
fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// A contiguous horizontal span of terminal cells sharing identical visual styling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledRun {
    /// UTF-8 cell text content for this run.
    pub text: String,
    /// Packed `0xRRGGBB` foreground color.
    pub fg: u32,
    /// Optional packed `0xRRGGBB` cell background color.
    pub bg: Option<u32>,
    /// Bold text attribute.
    pub bold: bool,
    /// Dim/faint text attribute (emulated via muted foreground in GPUI).
    pub dim: bool,
    /// Whether this run represents the active terminal cursor cell.
    pub is_cursor: bool,
}

/// A single rendered row of styled terminal spans.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RenderedLine {
    /// Ordered styled runs composing this terminal row.
    pub runs: Vec<StyledRun>,
}

/// Pure local VT100 terminal screen model backing a GPUI terminal pane.
pub struct TerminalGrid {
    parser: vt100::Parser,
    cols: u16,
    rows: u16,
    history: VecDeque<RenderedLine>,
    last_window: Vec<RenderedLine>,
}

impl Default for TerminalGrid {
    fn default() -> Self {
        Self::new(DEFAULT_COLS, DEFAULT_ROWS)
    }
}

impl TerminalGrid {
    /// Creates a new [`TerminalGrid`] with the given dimensions and 2,000-line scrollback.
    pub fn new(cols: u16, rows: u16) -> Self {
        let safe_cols = cols.max(1);
        let safe_rows = rows.max(1);
        Self {
            parser: vt100::Parser::new(safe_rows, safe_cols, TERMINAL_SCROLLBACK_LINES),
            cols: safe_cols,
            rows: safe_rows,
            history: VecDeque::new(),
            last_window: Vec::new(),
        }
    }

    /// Resets the screen contents to an empty screen while preserving current dimensions.
    pub fn reset(&mut self) {
        self.parser = vt100::Parser::new(self.rows, self.cols, TERMINAL_SCROLLBACK_LINES);
        self.history.clear();
        self.last_window.clear();
    }

    /// Feeds raw ANSI/VT100 bytes from a daemon snapshot or live output stream.
    pub fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let chunk = usize::from(self.rows).max(1);
        for piece in bytes.chunks(chunk) {
            self.parser.process(piece);
            self.capture_scrolled();
        }
    }

    /// Resizes the virtual terminal screen dimensions.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let safe_cols = cols.max(1);
        let safe_rows = rows.max(1);
        if safe_cols == self.cols && safe_rows == self.rows {
            return;
        }
        self.cols = safe_cols;
        self.rows = safe_rows;
        self.parser.set_size(safe_rows, safe_cols);
        self.reseed_scroll_window();
    }

    /// Returns `(cols, rows)` of this terminal grid.
    pub const fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Returns the zero-based `(row, col)` cursor position.
    pub fn cursor_pos(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    /// Returns `true` if the application explicitly hid the cursor.
    pub fn cursor_hidden(&self) -> bool {
        self.parser.screen().hide_cursor()
    }

    /// Returns `true` when the VT100 alternate screen buffer (`?1049h` / `?47h`) is active.
    pub fn alternate_screen(&self) -> bool {
        self.parser.screen().alternate_screen()
    }

    /// Returns the currently active xterm mouse tracking mode.
    pub fn mouse_protocol_mode(&self) -> vt100::MouseProtocolMode {
        self.parser.screen().mouse_protocol_mode()
    }

    /// Returns the currently active xterm mouse coordinate encoding.
    pub fn mouse_protocol_encoding(&self) -> vt100::MouseProtocolEncoding {
        self.parser.screen().mouse_protocol_encoding()
    }

    /// Returns `true` when DECCKM application cursor keys (`?1h`) are active.
    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    /// Returns `true` when xterm bracketed paste mode (`?2004h`) is active.
    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    /// Returns `true` when scroll-wheel events should be forwarded to the PTY instead of
    /// scrolling local normal-screen scrollback (active mouse tracking or alternate screen).
    pub fn wants_pty_wheel(&self) -> bool {
        self.mouse_protocol_mode() != vt100::MouseProtocolMode::None || self.alternate_screen()
    }

    /// Returns plain rendered screen text without ANSI escape sequences.
    pub fn plain_text(&self) -> String {
        self.parser.screen().contents()
    }

    /// Returns the total number of rendered lines (scrollback + viewport, or viewport-only in
    /// alternate screen) without cloning any [`RenderedLine`]s.
    pub fn rendered_line_count(&self) -> usize {
        let rows = usize::from(self.parser.screen().size().0);
        if self.parser.screen().alternate_screen() {
            rows
        } else {
            self.history.len() + rows
        }
    }

    /// Scrollback lines followed by the visible VT100 viewport.
    ///
    /// When the alternate screen buffer is active (full-screen TUI apps such as Claude Code,
    /// vim, or less), only the active viewport rows are returned so stale normal-screen
    /// scrollback never appears above the TUI.
    pub fn rendered_lines(&self) -> Vec<RenderedLine> {
        let alt = self.parser.screen().alternate_screen();
        let rows = usize::from(self.parser.screen().size().0);
        let hist_len = if alt { 0 } else { self.history.len() };
        let mut lines = Vec::with_capacity(hist_len + rows);
        if !alt {
            lines.extend(self.history.iter().cloned());
        }
        for row in 0..self.parser.screen().size().0 {
            lines.push(self.render_row(row, true));
        }
        lines
    }

    /// Hydrates pre-existing scrollback lines fetched from `session.read` before the
    /// current visible viewport, deduplicating trailing visible rows cleanly.
    ///
    /// Intended to be called immediately after [`Self::reset`] and [`Self::feed`] of
    /// the initial `session.attach` snapshot so attaching to an already-running session
    /// exposes its prior output above the viewport.
    pub fn seed_scrollback_prefix(&mut self, history_lines: &[String]) {
        let mut hist_end = history_lines.len();
        while hist_end > 0 && history_lines[hist_end - 1].is_empty() {
            hist_end -= 1;
        }
        let hist = &history_lines[..hist_end];
        if hist.is_empty() {
            return;
        }

        let screen = self.parser.screen();
        let (_, cols) = screen.size();
        let mut visible: Vec<String> = screen.rows(0, cols).collect();
        while visible.last().is_some_and(String::is_empty) {
            visible.pop();
        }

        let prefix_len = compute_scrollback_prefix_len(hist, &visible);
        if prefix_len == 0 {
            return;
        }
        let prefix = &hist[..prefix_len];

        let total = prefix.len() + self.history.len();
        let skip = total.saturating_sub(TERMINAL_SCROLLBACK_LINES);
        let prefix_skip = skip.min(prefix.len());
        let existing_skip = skip.saturating_sub(prefix.len());

        let mut combined = VecDeque::with_capacity(total.min(TERMINAL_SCROLLBACK_LINES));
        for line in &prefix[prefix_skip..] {
            combined.push_back(plain_rendered_line(line));
        }
        for line in self.history.drain(existing_skip..) {
            combined.push_back(line);
        }
        self.history = combined;
    }

    fn probe_scrollback_len(&mut self) -> usize {
        self.parser.set_scrollback(usize::MAX);
        let len = self.parser.screen().scrollback();
        self.parser.set_scrollback(0);
        len
    }

    fn capture_scrolled(&mut self) {
        if self.parser.screen().alternate_screen() {
            return;
        }
        let after = self.probe_scrollback_len();
        if after == 0 {
            self.last_window.clear();
            self.parser.set_scrollback(0);
            return;
        }
        let window_n = after.min(usize::from(self.rows).max(1));
        let window = self.read_scrollback_window(window_n);
        if window != self.last_window {
            for line in new_scroll_suffix(&self.last_window, &window) {
                self.push_history(line);
            }
            self.last_window = window;
        }
        self.parser.set_scrollback(0);
    }

    fn reseed_scroll_window(&mut self) {
        let after = self.probe_scrollback_len();
        if after == 0 {
            self.last_window.clear();
            return;
        }
        let window_n = after.min(usize::from(self.rows).max(1));
        self.last_window = self.read_scrollback_window(window_n);
        self.parser.set_scrollback(0);
    }

    fn read_scrollback_window(&mut self, n: usize) -> Vec<RenderedLine> {
        let n = n.min(usize::from(self.rows).max(1));
        self.parser.set_scrollback(n);
        let mut lines = Vec::with_capacity(n);
        for row in 0..u16::try_from(n).unwrap_or(u16::MAX) {
            lines.push(self.render_row(row, false));
        }
        self.parser.set_scrollback(0);
        lines
    }

    fn push_history(&mut self, line: RenderedLine) {
        self.history.push_back(line);
        while self.history.len() > TERMINAL_SCROLLBACK_LINES {
            self.history.pop_front();
        }
    }

    fn render_row(&self, row: u16, highlight_cursor: bool) -> RenderedLine {
        let screen = self.parser.screen();
        let (_, cols) = screen.size();
        let (cursor_row, cursor_col) = screen.cursor_position();
        let show_cursor = highlight_cursor && !screen.hide_cursor();

        let mut last_visible_col: Option<u16> = None;
        for col in 0..cols {
            let is_cursor = show_cursor && row == cursor_row && col == cursor_col;
            if is_cursor {
                last_visible_col = Some(col);
                continue;
            }
            if let Some(cell) = screen.cell(row, col)
                && (cell.has_contents()
                    || cell.bgcolor() != vt100::Color::Default
                    || cell.inverse())
            {
                last_visible_col = Some(col);
            }
        }

        let Some(end_col) = last_visible_col else {
            return RenderedLine::default();
        };

        let mut runs: Vec<StyledRun> = Vec::new();
        for col in 0..=end_col {
            let is_cursor = show_cursor && row == cursor_row && col == cursor_col;
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }

            let text = if cell.has_contents() {
                cell.contents()
            } else {
                " ".to_owned()
            };

            let (fg, bg) = if is_cursor {
                (CURSOR_FG_RGB, Some(CURSOR_BG_RGB))
            } else {
                let raw_fg = TerminalColor::from(cell.fgcolor()).to_fg_rgb();
                let raw_bg = TerminalColor::from(cell.bgcolor()).to_bg_rgb();
                if cell.inverse() {
                    (raw_bg.unwrap_or(DEFAULT_BG_RGB), Some(raw_fg))
                } else {
                    (raw_fg, raw_bg)
                }
            };

            let bold = cell.bold();
            let dim = false;

            if let Some(last) = runs.last_mut()
                && !is_cursor
                && !last.is_cursor
                && last.fg == fg
                && last.bg == bg
                && last.bold == bold
                && last.dim == dim
            {
                last.text.push_str(&text);
            } else {
                runs.push(StyledRun {
                    text,
                    fg,
                    bg,
                    bold,
                    dim,
                    is_cursor,
                });
            }
        }

        RenderedLine { runs }
    }
}

fn new_scroll_suffix(prev: &[RenderedLine], next: &[RenderedLine]) -> Vec<RenderedLine> {
    let max = prev.len().min(next.len());
    for overlap in (0..=max).rev() {
        if prev[prev.len() - overlap..] == next[..overlap] {
            return next[overlap..].to_vec();
        }
    }
    next.to_vec()
}

fn plain_rendered_line(text: &str) -> RenderedLine {
    if text.is_empty() {
        return RenderedLine::default();
    }
    RenderedLine {
        runs: vec![StyledRun {
            text: text.to_owned(),
            fg: DEFAULT_FG_RGB,
            bg: None,
            bold: false,
            dim: false,
            is_cursor: false,
        }],
    }
}

fn compute_scrollback_prefix_len(hist: &[String], visible: &[String]) -> usize {
    if visible.is_empty() {
        return hist.len();
    }
    let max_overlap = hist.len().min(visible.len());
    for overlap in (1..=max_overlap).rev() {
        if hist[hist.len() - overlap..] == visible[..overlap] {
            return hist.len() - overlap;
        }
    }
    // If only the live bottom prompt line mutated between `session.read` and `Snapshot`,
    // avoid duplicating the entire visible screen into scrollback.
    if visible.len() >= 2 && hist.len() >= visible.len() {
        let body_len = visible.len() - 1;
        let hist_body_start = hist.len() - visible.len();
        if hist[hist_body_start..hist_body_start + body_len] == visible[..body_len] {
            return hist_body_start;
        }
    }
    hist.len()
}

/// Selects the primary terminal font family and ordered fallback font families from
/// installed system fonts and an optional `WELLS_FONT_FAMILY` override.
///
/// Priority:
/// 1. Non-empty `env_override` (trimmed).
/// 2. First available preferred Nerd Font / monospace family (exact match in priority order),
///    then any font whose lowercase name contains `"nerd font"` and `"mono"`, then any
///    containing `"nerd font"`, then `"SF Mono"`, then `"Menlo"`.
///
/// Fallbacks include an installed Nerd Font when the primary family is not one, followed by
/// `"Menlo"`, `"PingFang TC"`, and `"Apple Color Emoji"` (filtered to available fonts when
/// present, or sensible macOS defaults otherwise).
pub fn select_terminal_fonts(
    available_fonts: &[String],
    env_override: Option<&str>,
) -> (String, Vec<String>) {
    let primary = env_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            PREFERRED_TERMINAL_FONTS
                .iter()
                .find_map(|candidate| find_font_ci(available_fonts, candidate))
        })
        .or_else(|| find_generic_nerd_font(available_fonts))
        .or_else(|| find_font_ci(available_fonts, "SF Mono"))
        .or_else(|| find_font_ci(available_fonts, "Menlo"))
        .unwrap_or_else(|| "Menlo".to_owned());

    let mut fallbacks: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, candidate: String| {
        if !candidate.eq_ignore_ascii_case(&primary)
            && !list
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&candidate))
        {
            list.push(candidate);
        }
    };

    if !is_nerd_font_name(&primary)
        && let Some(nerd_font) = find_installed_nerd_font(available_fonts)
    {
        push_unique(&mut fallbacks, nerd_font);
    }

    let mut matched_default = false;
    for &default_name in DEFAULT_FALLBACK_FONTS {
        if let Some(found) = find_font_ci(available_fonts, default_name) {
            matched_default = true;
            push_unique(&mut fallbacks, found);
        }
    }

    if !matched_default {
        for &default_name in DEFAULT_FALLBACK_FONTS {
            push_unique(&mut fallbacks, default_name.to_owned());
        }
    }

    (primary, fallbacks)
}

fn find_font_ci(available_fonts: &[String], target: &str) -> Option<String> {
    available_fonts
        .iter()
        .find(|font| font.eq_ignore_ascii_case(target))
        .cloned()
}

fn find_generic_nerd_font(available_fonts: &[String]) -> Option<String> {
    available_fonts
        .iter()
        .find(|font| {
            let lower = font.to_ascii_lowercase();
            lower.contains("nerd font") && lower.contains("mono")
        })
        .or_else(|| {
            available_fonts
                .iter()
                .find(|font| font.to_ascii_lowercase().contains("nerd font"))
        })
        .cloned()
}

fn find_installed_nerd_font(available_fonts: &[String]) -> Option<String> {
    PREFERRED_NERD_FONTS
        .iter()
        .find_map(|candidate| find_font_ci(available_fonts, candidate))
        .or_else(|| find_generic_nerd_font(available_fonts))
}

fn is_nerd_font_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("nerd font") || lower.ends_with(" nf") || lower.contains(" nf ")
}

/// Columns and rows that fit in a terminal viewport of `width_px` by `height_px`.
///
/// Returns `None` when the box is non-finite or smaller than one cell after padding.
pub fn fit_terminal_cells(width_px: f32, height_px: f32) -> Option<(u16, u16)> {
    if !width_px.is_finite() || !height_px.is_finite() {
        return None;
    }
    let inner_w = width_px - TERMINAL_PADDING_PX * 2.0;
    let inner_h = height_px - TERMINAL_PADDING_PX * 2.0;
    if inner_w < TERMINAL_CELL_WIDTH_PX || inner_h < TERMINAL_LINE_HEIGHT_PX {
        return None;
    }
    let cols = (inner_w / TERMINAL_CELL_WIDTH_PX).floor();
    let rows = (inner_h / TERMINAL_LINE_HEIGHT_PX).floor();
    if cols < 1.0 || rows < 1.0 || cols > f32::from(u16::MAX) || rows > f32::from(u16::MAX) {
        return None;
    }
    Some((cols as u16, rows as u16))
}

/// Encodes pasted text for a PTY. Newlines become carriage returns.
pub fn encode_paste(text: &str) -> Vec<u8> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\r');
        } else if ch == '\n' {
            out.push('\r');
        } else {
            out.push(ch);
        }
    }
    out.into_bytes()
}

/// Encodes pasted text for a PTY, optionally wrapping it in xterm bracketed paste escapes
/// (`\x1b[200~` ... `\x1b[201~`) when `bracketed_paste` is enabled.
///
/// Any embedded `\x1b[201~` sequence is stripped before wrapping to prevent bracketed-paste
/// escape injection.
pub fn encode_paste_for_mode(text: &str, bracketed_paste: bool) -> Vec<u8> {
    let normalized = encode_paste(text);
    if !bracketed_paste {
        return normalized;
    }
    let sanitized = String::from_utf8_lossy(&normalized).replace("\x1b[201~", "");
    let mut out = Vec::with_capacity(sanitized.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(sanitized.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    out
}

/// Encodes mouse-wheel scroll events for interactive TUI applications.
///
/// - When xterm mouse tracking is enabled (`mode != MouseProtocolMode::None`), emits `ticks`
///   SGR 1006 (`\x1b[<{btn};{col};{row}M`) or X10/Default (`\x1b[M<btn><col><row>`) wheel
///   reports (button `64` for up, `65` for down).
/// - Otherwise, when `alternate_screen` is active (Alternate Scroll Mode, matching iTerm2 /
///   Ghostty / Kitty for `less`, `man`, `git log`, etc.), emits `ticks` Up/Down arrow keys
///   respecting `application_cursor`.
/// - Returns `None` on the normal screen without mouse tracking (or when `ticks == 0`) so the
///   caller scrolls local `TerminalGrid` scrollback instead.
#[allow(clippy::too_many_arguments)]
pub fn encode_mouse_wheel(
    mode: vt100::MouseProtocolMode,
    encoding: vt100::MouseProtocolEncoding,
    alternate_screen: bool,
    application_cursor: bool,
    scroll_up: bool,
    col_1based: u16,
    row_1based: u16,
    ticks: usize,
) -> Option<Vec<u8>> {
    if ticks == 0 {
        return None;
    }
    let col = col_1based.max(1);
    let row = row_1based.max(1);

    if mode != vt100::MouseProtocolMode::None {
        let btn: u8 = if scroll_up { 64 } else { 65 };
        let mut out = Vec::with_capacity(ticks * 16);
        match encoding {
            vt100::MouseProtocolEncoding::Sgr => {
                let seq = format!("\x1b[<{btn};{col};{row}M");
                for _ in 0..ticks {
                    out.extend_from_slice(seq.as_bytes());
                }
            }
            vt100::MouseProtocolEncoding::Default | vt100::MouseProtocolEncoding::Utf8 => {
                let b_col = 32u8.saturating_add(col.clamp(1, 223) as u8);
                let b_row = 32u8.saturating_add(row.clamp(1, 223) as u8);
                let seq = [0x1b, b'[', b'M', 32u8 + btn, b_col, b_row];
                for _ in 0..ticks {
                    out.extend_from_slice(&seq);
                }
            }
        }
        return Some(out);
    }

    if alternate_screen {
        let seq: &[u8] = match (scroll_up, application_cursor) {
            (true, true) => b"\x1bOA",
            (true, false) => b"\x1b[A",
            (false, true) => b"\x1bOB",
            (false, false) => b"\x1b[B",
        };
        let mut out = Vec::with_capacity(ticks * seq.len());
        for _ in 0..ticks {
            out.extend_from_slice(seq);
        }
        return Some(out);
    }

    None
}

/// Zero-based display cell coordinate `(line, col)` in `TerminalGrid::rendered_lines()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TermCellPos {
    /// Zero-based line index across scrollback + viewport.
    pub line: usize,
    /// Zero-based display column offset (accounting for wide East Asian / CJK glyphs).
    pub col: usize,
}

/// Selection granularity triggered by single, double, or triple mouse clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    /// Character-level selection (single-click drag).
    Char,
    /// Word-level selection (double-click).
    Word,
    /// Full-line selection (triple-click or `⌘A`).
    Line,
}

/// Active mouse text selection inside a terminal pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSelection {
    /// Cell where the selection gesture started.
    pub anchor: TermCellPos,
    /// Cell where the selection gesture currently ends.
    pub focus: TermCellPos,
    /// Granularity mode for endpoint expansion.
    pub mode: SelectionMode,
}

impl TermSelection {
    /// Returns `true` if this selection selects no characters (a plain click without drag).
    pub fn is_empty(&self) -> bool {
        matches!(self.mode, SelectionMode::Char) && self.anchor == self.focus
    }

    /// Resolves this selection into an ordered `(start, end)` half-open cell range
    /// `[start, end)`, expanding endpoints cleanly for `Word` and `Line` modes.
    pub fn normalized(&self, lines: &[RenderedLine]) -> (TermCellPos, TermCellPos) {
        match self.mode {
            SelectionMode::Char => {
                if self.anchor <= self.focus {
                    (self.anchor, self.focus)
                } else {
                    (self.focus, self.anchor)
                }
            }
            SelectionMode::Line => {
                let start_line = self.anchor.line.min(self.focus.line);
                let end_line = self.anchor.line.max(self.focus.line);
                (
                    TermCellPos {
                        line: start_line,
                        col: 0,
                    },
                    TermCellPos {
                        line: end_line,
                        col: usize::MAX,
                    },
                )
            }
            SelectionMode::Word => {
                let (a_start, a_end) = word_bounds_at(lines, self.anchor);
                let (f_start, f_end) = word_bounds_at(lines, self.focus);
                (a_start.min(f_start), a_end.max(f_end))
            }
        }
    }
}

/// Concatenates the text runs of a [`RenderedLine`] into a plain string.
pub fn line_plain_text(line: &RenderedLine) -> String {
    let total_len: usize = line.runs.iter().map(|r| r.text.len()).sum();
    let mut out = String::with_capacity(total_len);
    for run in &line.runs {
        out.push_str(&run.text);
    }
    out
}

/// Display column width of a character (`1` for ASCII/normal, `2` for CJK / East Asian wide /
/// Fullwidth / Hangul / Emoji, `0` for control chars and combining marks).
pub fn char_width_for_col(ch: char) -> usize {
    if ch.is_ascii() {
        return if ch.is_ascii_control() { 0 } else { 1 };
    }
    let cp = ch as u32;
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
    ) {
        return 0;
    }
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Word,
    Space,
    Punct,
}

fn classify_word_char(ch: char) -> WordClass {
    if ch.is_whitespace() {
        WordClass::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        WordClass::Word
    } else {
        WordClass::Punct
    }
}

fn word_bounds_at(lines: &[RenderedLine], pos: TermCellPos) -> (TermCellPos, TermCellPos) {
    let Some(line) = lines.get(pos.line) else {
        return (pos, pos);
    };
    let mut spans: Vec<(usize, usize, WordClass)> = Vec::new();
    let mut col = 0usize;
    for run in &line.runs {
        for ch in run.text.chars() {
            let w = char_width_for_col(ch);
            if w == 0 {
                continue;
            }
            spans.push((col, col + w, classify_word_char(ch)));
            col += w;
        }
    }
    if spans.is_empty() {
        return (
            TermCellPos {
                line: pos.line,
                col: 0,
            },
            TermCellPos {
                line: pos.line,
                col: 0,
            },
        );
    }
    let Some(hit_idx) = spans
        .iter()
        .position(|&(start, end, _)| pos.col >= start && pos.col < end)
    else {
        return (
            TermCellPos {
                line: pos.line,
                col,
            },
            TermCellPos {
                line: pos.line,
                col,
            },
        );
    };
    let target_class = spans[hit_idx].2;
    let mut start_idx = hit_idx;
    while start_idx > 0 && spans[start_idx - 1].2 == target_class {
        start_idx -= 1;
    }
    let mut end_idx = hit_idx;
    while end_idx + 1 < spans.len() && spans[end_idx + 1].2 == target_class {
        end_idx += 1;
    }
    (
        TermCellPos {
            line: pos.line,
            col: spans[start_idx].0,
        },
        TermCellPos {
            line: pos.line,
            col: spans[end_idx].1,
        },
    )
}

/// Extracts plain UTF-8 text covered by `selection` across `lines`, respecting wide CJK display
/// columns, trimming right-edge padding spaces, and joining multi-line selections with `\n`.
pub fn extract_selected_text(lines: &[RenderedLine], selection: &TermSelection) -> String {
    if lines.is_empty() || selection.is_empty() {
        return String::new();
    }
    let (start, end) = selection.normalized(lines);
    if start >= end {
        return String::new();
    }
    let start_line = start.line.min(lines.len().saturating_sub(1));
    let end_line = end.line.min(lines.len().saturating_sub(1));

    let mut extracted: Vec<String> = Vec::with_capacity(end_line - start_line + 1);
    for (line_idx, line) in lines.iter().enumerate().take(end_line + 1).skip(start_line) {
        let sel_start = if line_idx == start.line { start.col } else { 0 };
        let sel_end = if line_idx == end.line {
            end.col
        } else {
            usize::MAX
        };
        if sel_start >= sel_end {
            extracted.push(String::new());
            continue;
        }

        let mut row_text = String::new();
        let mut col = 0usize;
        let mut last_non_space_end = 0usize;
        let mut prev_selected = false;

        for run in &line.runs {
            for ch in run.text.chars() {
                let w = char_width_for_col(ch);
                let c_start = col;
                let c_end = col + w;
                let selected = if w == 0 {
                    prev_selected
                } else {
                    c_start < sel_end && c_end > sel_start
                };
                if selected {
                    row_text.push(ch);
                }
                if !ch.is_whitespace() && w > 0 {
                    last_non_space_end = c_end;
                }
                prev_selected = selected;
                col = c_end;
            }
        }

        if sel_end >= last_non_space_end {
            let trimmed_len = row_text.trim_end_matches(' ').len();
            row_text.truncate(trimmed_len);
        }
        extracted.push(row_text);
    }

    extracted.join("\n")
}

/// Returns a copy of `line` with runs cleanly split at UTF-8 character boundaries and highlighted
/// with `selection_bg` wherever `line_idx` intersects `range`.
pub fn apply_selection_to_line(
    line: &RenderedLine,
    line_idx: usize,
    range: Option<(TermCellPos, TermCellPos)>,
    selection_bg: u32,
) -> RenderedLine {
    let Some((start, end)) = range else {
        return line.clone();
    };
    if start >= end || line_idx < start.line || line_idx > end.line || line.runs.is_empty() {
        return line.clone();
    }
    let sel_start = if line_idx == start.line { start.col } else { 0 };
    let sel_end = if line_idx == end.line {
        end.col
    } else {
        usize::MAX
    };
    if sel_start >= sel_end {
        return line.clone();
    }

    let mut out_runs: Vec<StyledRun> = Vec::with_capacity(line.runs.len() + 2);
    let mut col = 0usize;
    let mut prev_selected = false;

    for run in &line.runs {
        let mut cur_buf = String::new();
        let mut cur_selected: Option<bool> = None;

        for ch in run.text.chars() {
            let w = char_width_for_col(ch);
            let c_start = col;
            let c_end = col + w;
            let selected = if w == 0 {
                prev_selected
            } else {
                c_start < sel_end && c_end > sel_start
            };

            if let Some(prev_flag) = cur_selected
                && prev_flag != selected
                && !cur_buf.is_empty()
            {
                push_selection_subrun(
                    &mut out_runs,
                    run,
                    std::mem::take(&mut cur_buf),
                    prev_flag,
                    selection_bg,
                );
            }
            cur_selected = Some(selected);
            cur_buf.push(ch);
            prev_selected = selected;
            col = c_end;
        }

        if let Some(flag) = cur_selected
            && !cur_buf.is_empty()
        {
            push_selection_subrun(&mut out_runs, run, cur_buf, flag, selection_bg);
        }
    }

    RenderedLine { runs: out_runs }
}

fn push_selection_subrun(
    out: &mut Vec<StyledRun>,
    base: &StyledRun,
    text: String,
    selected: bool,
    selection_bg: u32,
) {
    let fg = if selected && base.is_cursor {
        DEFAULT_FG_RGB
    } else {
        base.fg
    };
    let bg = if selected {
        Some(selection_bg)
    } else {
        base.bg
    };
    out.push(StyledRun {
        text,
        fg,
        bg,
        bold: base.bold,
        dim: base.dim,
        is_cursor: base.is_cursor && !selected,
    });
}

/// Converts pane-local pixel coordinates `(local_x, local_y)` into a clamped [`TermCellPos`].
///
/// Follows GPUI's scroll offset convention where `scroll_offset_y <= 0.0` (`0.0` at the top,
/// increasingly negative as the viewport scrolls downward).
pub fn pixel_to_cell(
    local_x: f32,
    local_y: f32,
    padding: f32,
    char_width: f32,
    line_height: f32,
    scroll_offset_y: f32,
    line_count: usize,
) -> TermCellPos {
    let content_x = (local_x - padding).max(0.0);
    let content_y = ((local_y - padding) - scroll_offset_y).max(0.0);

    let col = if char_width.is_finite() && char_width > 0.0 {
        (content_x / char_width).floor() as usize
    } else {
        0
    };
    let raw_line = if line_height.is_finite() && line_height > 0.0 {
        (content_y / line_height).floor() as usize
    } else {
        0
    };
    let line = if line_count == 0 {
        0
    } else {
        raw_line.min(line_count - 1)
    };

    TermCellPos { line, col }
}

/// Encodes a GPUI keystroke into raw PTY stdin bytes suitable for `session.input`.
///
/// Returns `None` for macOS `Cmd` shortcuts (`cmd == true`) and unhandled non-printable keys.
pub fn encode_keystroke(
    key: &str,
    key_char: Option<&str>,
    ctrl: bool,
    alt: bool,
    cmd: bool,
) -> Option<Vec<u8>> {
    if cmd {
        return None;
    }

    let lower = key.to_ascii_lowercase();

    if ctrl {
        if lower == "space" || lower == " " {
            return Some(vec![0x00]);
        }
        if lower.len() == 1 {
            let b = lower.as_bytes()[0];
            return match b {
                b'a'..=b'z' => Some(vec![b - b'a' + 1]),
                b'[' => Some(vec![0x1b]),
                b'\\' => Some(vec![0x1c]),
                b']' => Some(vec![0x1d]),
                b'^' | b'6' => Some(vec![0x1e]),
                b'_' | b'-' => Some(vec![0x1f]),
                _ => None,
            };
        }
        return None;
    }

    match lower.as_str() {
        "enter" | "return" => return Some(b"\r".to_vec()),
        "backspace" => return Some(b"\x7f".to_vec()),
        "delete" => return Some(b"\x1b[3~".to_vec()),
        "tab" => return Some(b"\t".to_vec()),
        "escape" => return Some(b"\x1b".to_vec()),
        "up" => return Some(b"\x1b[A".to_vec()),
        "down" => return Some(b"\x1b[B".to_vec()),
        "right" => return Some(b"\x1b[C".to_vec()),
        "left" => return Some(b"\x1b[D".to_vec()),
        "home" => return Some(b"\x1b[H".to_vec()),
        "end" => return Some(b"\x1b[F".to_vec()),
        "pageup" => return Some(b"\x1b[5~".to_vec()),
        "pagedown" => return Some(b"\x1b[6~".to_vec()),
        "space" => return Some(b" ".to_vec()),
        _ => {}
    }

    if alt {
        if key.len() == 1 {
            let b = key.as_bytes()[0];
            if b.is_ascii_graphic() || b == b' ' {
                return Some(vec![0x1b, b]);
            }
        }
        if let Some(ch) = key_char
            && !ch.is_empty()
            && !ch.chars().all(char::is_control)
        {
            return Some(ch.as_bytes().to_vec());
        }
        return None;
    }

    if let Some(ch) = key_char
        && !ch.is_empty()
        && !ch.chars().all(char::is_control)
    {
        return Some(ch.as_bytes().to_vec());
    }

    if key.chars().count() == 1 && !key.chars().all(char::is_control) {
        return Some(key.as_bytes().to_vec());
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_grid_renders_plain_text_ansi_16_256_truecolor_bold_and_cursor() {
        let mut grid = TerminalGrid::new(40, 6);
        grid.feed(
            b"plain \x1b[1;31mbold-red\x1b[0m \x1b[38;5;196mx256\x1b[0m \x1b[38;2;10;200;150;48;2;1;2;3mrgb\x1b[0m",
        );

        assert!(grid.plain_text().contains("plain bold-red x256 rgb"));
        let (crow, ccol) = grid.cursor_pos();
        assert_eq!(crow, 0);
        assert_eq!(ccol, 23);

        let lines = grid.rendered_lines();
        assert_eq!(lines.len(), 6);
        let row0 = &lines[0].runs;

        // Verify styled runs exist for plain, bold-red, x256, truecolor rgb, and cursor cell.
        let bold_red = row0
            .iter()
            .find(|r| r.text == "bold-red")
            .expect("bold-red run");
        assert!(bold_red.bold);
        assert_eq!(bold_red.fg, ANSI_16_PALETTE[1]);
        assert_eq!(bold_red.bg, None);

        let x256 = row0.iter().find(|r| r.text == "x256").expect("x256 run");
        assert_eq!(x256.fg, indexed_color_to_rgb(196));

        let rgb_run = row0.iter().find(|r| r.text == "rgb").expect("rgb run");
        assert_eq!(rgb_run.fg, 0x0AC896);
        assert_eq!(rgb_run.bg, Some(0x010203));

        let cursor_run = row0.iter().find(|r| r.is_cursor).expect("cursor cell");
        assert_eq!(cursor_run.fg, CURSOR_FG_RGB);
        assert_eq!(cursor_run.bg, Some(CURSOR_BG_RGB));
    }

    #[test]
    fn terminal_grid_resize_and_reset_work() {
        let mut grid = TerminalGrid::new(80, 24);
        grid.feed(b"hello world");
        assert!(grid.plain_text().contains("hello world"));

        grid.resize(100, 30);
        assert_eq!(grid.size(), (100, 30));
        assert_eq!(grid.rendered_lines().len(), 30);

        grid.reset();
        assert_eq!(grid.plain_text().trim(), "");
        assert_eq!(grid.cursor_pos(), (0, 0));
    }

    #[test]
    fn indexed_color_palette_covers_ansi_cube_and_grayscale() {
        assert_eq!(indexed_color_to_rgb(0), ANSI_16_PALETTE[0]);
        assert_eq!(indexed_color_to_rgb(15), ANSI_16_PALETTE[15]);
        // Color cube index 16 is pure black (0, 0, 0), 231 is pure white (255, 255, 255).
        assert_eq!(indexed_color_to_rgb(16), 0x000000);
        assert_eq!(indexed_color_to_rgb(231), 0xFFFFFF);
        // Grayscale ramp starts at 232 (#080808) and ends at 255 (#EEEEEE).
        assert_eq!(indexed_color_to_rgb(232), 0x080808);
        assert_eq!(indexed_color_to_rgb(255), 0xEEEEEE);
    }

    #[test]
    fn encode_keystroke_handles_special_keys_ctrl_utf8_and_ignores_cmd() {
        assert_eq!(
            encode_keystroke("enter", None, false, false, false),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            encode_keystroke("backspace", None, false, false, false),
            Some(b"\x7f".to_vec())
        );
        assert_eq!(
            encode_keystroke("tab", None, false, false, false),
            Some(b"\t".to_vec())
        );
        assert_eq!(
            encode_keystroke("escape", None, false, false, false),
            Some(b"\x1b".to_vec())
        );
        assert_eq!(
            encode_keystroke("up", None, false, false, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_keystroke("down", None, false, false, false),
            Some(b"\x1b[B".to_vec())
        );
        assert_eq!(
            encode_keystroke("right", None, false, false, false),
            Some(b"\x1b[C".to_vec())
        );
        assert_eq!(
            encode_keystroke("left", None, false, false, false),
            Some(b"\x1b[D".to_vec())
        );
        assert_eq!(
            encode_keystroke("space", Some(" "), false, false, false),
            Some(b" ".to_vec())
        );

        // Ctrl+A..Z control codes
        assert_eq!(
            encode_keystroke("a", None, true, false, false),
            Some(vec![0x01])
        );
        assert_eq!(
            encode_keystroke("c", None, true, false, false),
            Some(vec![0x03])
        );
        assert_eq!(
            encode_keystroke("d", None, true, false, false),
            Some(vec![0x04])
        );
        assert_eq!(
            encode_keystroke("l", None, true, false, false),
            Some(vec![0x0c])
        );
        assert_eq!(
            encode_keystroke("z", None, true, false, false),
            Some(vec![0x1a])
        );

        // Printable ASCII & UTF-8 characters
        assert_eq!(
            encode_keystroke("a", Some("A"), false, false, false),
            Some(b"A".to_vec())
        );
        assert_eq!(
            encode_keystroke("q", Some("你"), false, false, false),
            Some("你".as_bytes().to_vec())
        );

        // Alt+key meta prefix
        assert_eq!(
            encode_keystroke("b", None, false, true, false),
            Some(b"\x1bb".to_vec())
        );

        // Cmd shortcuts are ignored by terminal encoder
        assert_eq!(encode_keystroke("n", Some("n"), false, false, true), None);
        assert_eq!(encode_keystroke("v", Some("v"), false, false, true), None);
        assert_eq!(encode_keystroke("d", None, false, false, true), None);
    }

    #[test]
    fn scrollback_keeps_lines_above_the_viewport() {
        let mut grid = TerminalGrid::new(20, 4);
        for n in 1..=10 {
            grid.feed(format!("{n}\r\n").as_bytes());
        }
        let transcript = line_text(&grid);
        assert!(
            transcript.iter().any(|line| line == "1"),
            "missing scrolled line in {transcript:?}"
        );
        assert!(transcript.len() > 4, "{transcript:?}");
        assert_eq!(grid.size(), (20, 4));
    }

    #[test]
    fn paste_newlines_become_carriage_returns() {
        assert_eq!(encode_paste("a\nb"), b"a\rb");
        assert_eq!(encode_paste("a\r\nb"), b"a\rb");
        assert_eq!(encode_paste("a\rb"), b"a\rb");
        assert_eq!(encode_paste("plain"), b"plain");
    }

    #[test]
    fn encode_paste_for_mode_wraps_bracketed_paste_and_strips_escape_injection() {
        assert_eq!(encode_paste_for_mode("a\nb", false), b"a\rb");
        assert_eq!(
            encode_paste_for_mode("line1\nline2", true),
            b"\x1b[200~line1\rline2\x1b[201~"
        );
        // Embedded `\x1b[201~` must be stripped so pasted data cannot break out of bracketed paste.
        assert_eq!(
            encode_paste_for_mode("safe\x1b[201~rm -rf /", true),
            b"\x1b[200~saferm -rf /\x1b[201~"
        );
    }

    #[test]
    fn encode_mouse_wheel_handles_sgr_x10_alternate_scroll_and_normal_screen() {
        use vt100::{MouseProtocolEncoding, MouseProtocolMode};

        // SGR 1006 scroll up & down
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::PressRelease,
                MouseProtocolEncoding::Sgr,
                true,
                false,
                true,
                12,
                5,
                2
            ),
            Some(b"\x1b[<64;12;5M\x1b[<64;12;5M".to_vec())
        );
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::ButtonMotion,
                MouseProtocolEncoding::Sgr,
                false,
                false,
                false,
                1,
                1,
                1
            ),
            Some(b"\x1b[<65;1;1M".to_vec())
        );

        // X10 / Default encoding up & down (with clamping at 223)
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::PressRelease,
                MouseProtocolEncoding::Default,
                true,
                false,
                true,
                10,
                20,
                1
            ),
            Some(vec![0x1b, b'[', b'M', 32 + 64, 32 + 10, 32 + 20])
        );
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::PressRelease,
                MouseProtocolEncoding::Default,
                true,
                false,
                false,
                500,
                300,
                1
            ),
            Some(vec![0x1b, b'[', b'M', 32 + 65, 255, 255])
        );

        // Alternate Scroll Mode (no mouse tracking, alternate screen active)
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::None,
                MouseProtocolEncoding::Default,
                true,
                false,
                true,
                1,
                1,
                3
            ),
            Some(b"\x1b[A\x1b[A\x1b[A".to_vec())
        );
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::None,
                MouseProtocolEncoding::Default,
                true,
                true,
                true,
                1,
                1,
                2
            ),
            Some(b"\x1bOA\x1bOA".to_vec())
        );
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::None,
                MouseProtocolEncoding::Default,
                true,
                true,
                false,
                1,
                1,
                1
            ),
            Some(b"\x1bOB".to_vec())
        );

        // Normal screen without mouse tracking returns None (scroll local scrollback)
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::None,
                MouseProtocolEncoding::Default,
                false,
                false,
                true,
                1,
                1,
                1
            ),
            None
        );

        // Zero ticks always returns None
        assert_eq!(
            encode_mouse_wheel(
                MouseProtocolMode::PressRelease,
                MouseProtocolEncoding::Sgr,
                true,
                false,
                true,
                1,
                1,
                0
            ),
            None
        );
    }

    #[test]
    fn terminal_grid_mode_queries_and_alternate_screen_hide_normal_scrollback() {
        let mut grid = TerminalGrid::new(40, 4);
        for i in 1..=8 {
            grid.feed(format!("normal-{i}\r\n").as_bytes());
        }
        assert!(!grid.alternate_screen());
        assert!(!grid.wants_pty_wheel());
        assert!(grid.rendered_lines().len() > 4);

        // Enter alternate screen with SGR mouse tracking, bracketed paste, and app cursor.
        grid.feed(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1hTUI_ONLY");
        assert!(grid.alternate_screen());
        assert_eq!(
            grid.mouse_protocol_mode(),
            vt100::MouseProtocolMode::PressRelease
        );
        assert_eq!(
            grid.mouse_protocol_encoding(),
            vt100::MouseProtocolEncoding::Sgr
        );
        assert!(grid.bracketed_paste());
        assert!(grid.application_cursor());
        assert!(grid.wants_pty_wheel());
        // Alternate screen renders only the 4 viewport rows, never prepending normal scrollback.
        assert_eq!(grid.rendered_lines().len(), 4);
        assert!(!line_text(&grid).iter().any(|l| l.contains("normal-1")));

        // Leaving alternate screen restores normal scrollback without duplication.
        grid.feed(b"\x1b[?1049l\x1b[?1000l");
        assert!(!grid.alternate_screen());
        assert!(!grid.wants_pty_wheel());
        let restored = line_text(&grid);
        assert_eq!(
            restored.iter().filter(|l| l.as_str() == "normal-1").count(),
            1
        );
    }

    #[test]
    fn selection_extract_and_highlight_handle_single_multi_reverse_word_line_and_cjk() {
        let lines = vec![
            plain_rendered_line("hello world   "),
            plain_rendered_line("中文測試 abc"),
            plain_rendered_line("third_line end"),
        ];

        // 1. Single-line Char selection
        let sel_single = TermSelection {
            anchor: TermCellPos { line: 0, col: 0 },
            focus: TermCellPos { line: 0, col: 5 },
            mode: SelectionMode::Char,
        };
        assert!(!sel_single.is_empty());
        assert_eq!(extract_selected_text(&lines, &sel_single), "hello");

        // 2. Multi-line forward and reverse drag produce identical text
        let sel_multi = TermSelection {
            anchor: TermCellPos { line: 0, col: 6 },
            focus: TermCellPos { line: 2, col: 10 },
            mode: SelectionMode::Char,
        };
        let sel_reverse = TermSelection {
            anchor: TermCellPos { line: 2, col: 10 },
            focus: TermCellPos { line: 0, col: 6 },
            mode: SelectionMode::Char,
        };
        let expected_multi = "world\n中文測試 abc\nthird_line";
        assert_eq!(extract_selected_text(&lines, &sel_multi), expected_multi);
        assert_eq!(extract_selected_text(&lines, &sel_reverse), expected_multi);

        // 3. Wide CJK character selection by display columns ('中'=0..2, '文'=2..4, '測'=4..6, '試'=6..8, ' '=8..9, 'a'=9..10)
        let sel_cjk = TermSelection {
            anchor: TermCellPos { line: 1, col: 2 },
            focus: TermCellPos { line: 1, col: 10 },
            mode: SelectionMode::Char,
        };
        assert_eq!(extract_selected_text(&lines, &sel_cjk), "文測試 a");

        // 4. apply_selection_to_line splits runs cleanly on UTF-8 boundaries and applies SELECTION_BG_RGB
        let range_cjk = Some(sel_cjk.normalized(&lines));
        let highlighted = apply_selection_to_line(&lines[1], 1, range_cjk, SELECTION_BG_RGB);
        assert_eq!(line_plain_text(&highlighted), "中文測試 abc");
        let selected_runs: Vec<&StyledRun> = highlighted
            .runs
            .iter()
            .filter(|r| r.bg == Some(SELECTION_BG_RGB))
            .collect();
        assert_eq!(selected_runs.len(), 1);
        assert_eq!(selected_runs[0].text, "文測試 a");

        // 5. Word mode double-click on "world" and "third_line"
        let sel_word = TermSelection {
            anchor: TermCellPos { line: 0, col: 8 },
            focus: TermCellPos { line: 0, col: 8 },
            mode: SelectionMode::Word,
        };
        assert!(!sel_word.is_empty());
        assert_eq!(extract_selected_text(&lines, &sel_word), "world");

        let sel_word_drag = TermSelection {
            anchor: TermCellPos { line: 2, col: 12 },
            focus: TermCellPos { line: 2, col: 2 },
            mode: SelectionMode::Word,
        };
        assert_eq!(
            extract_selected_text(&lines, &sel_word_drag),
            "third_line end"
        );

        // 6. Line mode (triple-click / Cmd+A) trims right-edge trailing spaces
        let sel_line = TermSelection {
            anchor: TermCellPos { line: 0, col: 3 },
            focus: TermCellPos { line: 0, col: 3 },
            mode: SelectionMode::Line,
        };
        assert_eq!(extract_selected_text(&lines, &sel_line), "hello world");

        let sel_all = TermSelection {
            anchor: TermCellPos { line: 0, col: 0 },
            focus: TermCellPos { line: 2, col: 0 },
            mode: SelectionMode::Line,
        };
        assert_eq!(
            extract_selected_text(&lines, &sel_all),
            "hello world\n中文測試 abc\nthird_line end"
        );
    }

    #[test]
    fn pixel_to_cell_accounts_for_padding_and_negative_scroll_offset() {
        // At scroll_offset_y = 0, padding = 12, char_width = 7.5, line_height = 17.0:
        // local_x = 12 + 3*7.5 + 1 = 35.5 -> col 3; local_y = 12 + 2*17 + 1 = 47 -> line 2.
        assert_eq!(
            pixel_to_cell(35.5, 47.0, 12.0, 7.5, 17.0, 0.0, 100),
            TermCellPos { line: 2, col: 3 }
        );

        // Scrolled down by 10 lines -> scroll_offset_y = -170.0:
        // local_y = 12 + 2*17 + 1 = 47 -> content_y = 35 - (-170) = 205 -> line 12.
        assert_eq!(
            pixel_to_cell(35.5, 47.0, 12.0, 7.5, 17.0, -170.0, 100),
            TermCellPos { line: 12, col: 3 }
        );

        // Clamped safely at negative coordinates and past end of lines.
        assert_eq!(
            pixel_to_cell(-20.0, -10.0, 12.0, 7.5, 17.0, 0.0, 10),
            TermCellPos { line: 0, col: 0 }
        );
        assert_eq!(
            pixel_to_cell(20.0, 5000.0, 12.0, 7.5, 17.0, -500.0, 10),
            TermCellPos { line: 9, col: 1 }
        );
    }

    #[test]
    fn fit_terminal_cells_uses_font_metrics() {
        assert_eq!(fit_terminal_cells(1000.0, 400.0), Some((130, 22)));
        assert_ne!(
            fit_terminal_cells(1000.0, 400.0),
            Some((DEFAULT_COLS, DEFAULT_ROWS))
        );
        assert_eq!(fit_terminal_cells(f32::NAN, 400.0), None);
        assert_eq!(fit_terminal_cells(10.0, 10.0), None);
    }

    #[test]
    fn seed_scrollback_prefix_deduplicates_visible_rows_and_trailing_empty_lines() {
        let mut grid = TerminalGrid::new(40, 4);
        // Simulate initial attach snapshot showing only the last 3 lines + 1 empty row.
        grid.feed(b"line-08\r\nline-09\r\nline-10");

        let history: Vec<String> = (1..=10)
            .map(|n| format!("line-{n:02}"))
            .chain(std::iter::once(String::new()))
            .collect();
        grid.seed_scrollback_prefix(&history);

        let lines = line_text(&grid);
        let expected: Vec<String> = (1..=10).map(|n| format!("line-{n:02}")).collect();
        assert_eq!(lines, expected);
    }

    #[test]
    fn seed_scrollback_prefix_handles_partial_overlap_and_prompt_update() {
        let mut grid = TerminalGrid::new(40, 4);
        // Snapshot saw one extra line beyond `session.read`.
        grid.feed(b"line-04\r\nline-05\r\nline-06");
        let history: Vec<String> = (1..=5).map(|n| format!("line-{n:02}")).collect();
        grid.seed_scrollback_prefix(&history);
        let expected: Vec<String> = (1..=6).map(|n| format!("line-{n:02}")).collect();
        assert_eq!(line_text(&grid), expected);

        // Snapshot prompt line changed slightly between `session.read` and `Snapshot`.
        grid.reset();
        grid.feed(b"line-04\r\nline-05\r\nprompt> ls");
        let history2 = vec![
            "line-01".to_owned(),
            "line-02".to_owned(),
            "line-03".to_owned(),
            "line-04".to_owned(),
            "line-05".to_owned(),
            "prompt>".to_owned(),
        ];
        grid.seed_scrollback_prefix(&history2);
        assert_eq!(
            line_text(&grid),
            vec![
                "line-01",
                "line-02",
                "line-03",
                "line-04",
                "line-05",
                "prompt> ls",
            ]
        );
    }

    #[test]
    fn seed_scrollback_prefix_enforces_scrollback_cap() {
        let mut grid = TerminalGrid::new(40, 4);
        grid.feed(b"visible-1\r\nvisible-2");

        let total_prefix = TERMINAL_SCROLLBACK_LINES + 250;
        let mut history: Vec<String> = (1..=total_prefix).map(|n| format!("old-{n}")).collect();
        history.push("visible-1".to_owned());
        history.push("visible-2".to_owned());

        grid.seed_scrollback_prefix(&history);

        let rendered = grid.rendered_lines();
        // History capped at TERMINAL_SCROLLBACK_LINES plus 4 viewport rows.
        assert_eq!(rendered.len(), TERMINAL_SCROLLBACK_LINES + 4);
        let texts = line_text(&grid);
        assert_eq!(texts.first().map(String::as_str), Some("old-251"));
        assert_eq!(texts.last().map(String::as_str), Some("visible-2"));
    }

    #[test]
    fn select_terminal_fonts_respects_env_override_and_nerd_font_fallback() {
        let installed = vec![
            "Menlo".to_owned(),
            "PingFang TC".to_owned(),
            "Apple Color Emoji".to_owned(),
            "JetBrainsMono Nerd Font Mono".to_owned(),
        ];
        let (primary, fallbacks) = select_terminal_fonts(&installed, Some("  SF Mono  "));
        assert_eq!(primary, "SF Mono");
        assert_eq!(
            fallbacks,
            vec![
                "JetBrainsMono Nerd Font Mono",
                "Menlo",
                "PingFang TC",
                "Apple Color Emoji"
            ]
        );
    }

    #[test]
    fn select_terminal_fonts_prefers_installed_nerd_font_priority() {
        let installed = vec![
            "Menlo".to_owned(),
            "SF Mono".to_owned(),
            "Hack Nerd Font Mono".to_owned(),
            "JetBrainsMono Nerd Font Mono".to_owned(),
            "PingFang TC".to_owned(),
            "Apple Color Emoji".to_owned(),
        ];
        let (primary, fallbacks) = select_terminal_fonts(&installed, Some("   "));
        assert_eq!(primary, "JetBrainsMono Nerd Font Mono");
        assert_eq!(fallbacks, vec!["Menlo", "PingFang TC", "Apple Color Emoji"]);
    }

    #[test]
    fn select_terminal_fonts_falls_back_to_generic_nerd_font_mono_then_any_nerd_font() {
        let installed_mono = vec![
            "Menlo".to_owned(),
            "Iosevka Nerd Font".to_owned(),
            "Iosevka Nerd Font Mono".to_owned(),
        ];
        let (primary, fallbacks) = select_terminal_fonts(&installed_mono, None);
        assert_eq!(primary, "Iosevka Nerd Font Mono");
        assert_eq!(fallbacks, vec!["Menlo"]);

        let installed_prop = vec!["Menlo".to_owned(), "Iosevka Nerd Font".to_owned()];
        let (primary, fallbacks) = select_terminal_fonts(&installed_prop, None);
        assert_eq!(primary, "Iosevka Nerd Font");
        assert_eq!(fallbacks, vec!["Menlo"]);
    }

    #[test]
    fn select_terminal_fonts_falls_back_to_sf_mono_and_menlo_when_no_nerd_fonts() {
        let sf_only = vec![
            "SF Mono".to_owned(),
            "Menlo".to_owned(),
            "PingFang TC".to_owned(),
            "Apple Color Emoji".to_owned(),
        ];
        let (primary, fallbacks) = select_terminal_fonts(&sf_only, None);
        assert_eq!(primary, "SF Mono");
        assert_eq!(fallbacks, vec!["Menlo", "PingFang TC", "Apple Color Emoji"]);

        let empty: Vec<String> = Vec::new();
        let (primary, fallbacks) = select_terminal_fonts(&empty, None);
        assert_eq!(primary, "Menlo");
        assert_eq!(fallbacks, vec!["PingFang TC", "Apple Color Emoji"]);
    }

    fn line_text(grid: &TerminalGrid) -> Vec<String> {
        grid.rendered_lines()
            .into_iter()
            .map(|line| {
                line.runs
                    .into_iter()
                    .map(|run| run.text)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .filter(|text: &String| !text.is_empty())
            .collect()
    }
}

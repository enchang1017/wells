//! Pure VT100 terminal grid, ANSI/TrueColor style resolver, and keyboard byte encoder.

use std::collections::VecDeque;

use wells_protocol::{DEFAULT_COLS, DEFAULT_ROWS};

use crate::terminal_links::{HyperlinkOverlay, LineLink, Osc8Event, Osc8Scanner};

/// Scrollback history lines retained per terminal pane in `wells-app`.
pub const TERMINAL_SCROLLBACK_LINES: usize = 2_000;

/// Monospace point size used by the terminal pane by default.
pub const TERMINAL_FONT_PX: f32 = 13.0;
/// Minimum allowed terminal font size in logical pixels (`⌘-`).
pub const MIN_TERMINAL_FONT_PX: f32 = 10.0;
/// Maximum allowed terminal font size in logical pixels (`⌘+`).
pub const MAX_TERMINAL_FONT_PX: f32 = 24.0;
/// Font zoom step in logical pixels for `⌘+` / `⌘-`.
pub const TERMINAL_FONT_ZOOM_STEP_PX: f32 = 1.0;
/// Line box height in logical pixels at [`TERMINAL_FONT_PX`].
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
/// Non-active terminal search match highlight background (soft amber tint).
pub const SEARCH_MATCH_BG_RGB: u32 = 0x5C4312;
/// Active/current terminal search match highlight background (bright amber).
pub const SEARCH_CURRENT_BG_RGB: u32 = 0xF59E0B;
/// Active/current terminal search match highlight foreground (high-contrast dark).
pub const SEARCH_CURRENT_FG_RGB: u32 = 0x0D1117;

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
    pub wrapped: bool,
    pub links: Vec<LineLink>,
}

/// Pure local VT100 terminal screen model backing a GPUI terminal pane.
pub struct TerminalGrid {
    parser: vt100::Parser,
    cols: u16,
    rows: u16,
    history: VecDeque<RenderedLine>,
    last_window: Vec<RenderedLine>,
    osc8: Osc8Scanner,
    hyperlinks: HyperlinkOverlay,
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
            osc8: Osc8Scanner::default(),
            hyperlinks: HyperlinkOverlay::default(),
        }
    }

    /// Resets the screen contents to an empty screen while preserving current dimensions.
    pub fn reset(&mut self) {
        self.parser = vt100::Parser::new(self.rows, self.cols, TERMINAL_SCROLLBACK_LINES);
        self.history.clear();
        self.last_window.clear();
        self.osc8 = Osc8Scanner::default();
        self.hyperlinks.clear();
    }

    /// Clears both scrollback history and visible screen contents (`⌘K`), preserving grid size.
    pub fn clear_scrollback_and_screen(&mut self) {
        self.reset();
    }

    /// Feeds raw ANSI/VT100 bytes from a daemon snapshot or live output stream.
    pub fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        for event in self.osc8.scan(bytes) {
            match event {
                Osc8Event::Text(text) => self.feed_text(&text),
                Osc8Event::Open(uri) => self.hyperlinks.open(uri, self.parser.screen()),
                Osc8Event::Close => self.hyperlinks.close(self.parser.screen()),
            }
        }
    }

    fn feed_text(&mut self, bytes: &[u8]) {
        let chunk = usize::from(self.rows).max(1);
        for piece in bytes.chunks(chunk) {
            let was_alternate = self.parser.screen().alternate_screen();
            self.parser.process(piece);
            if was_alternate != self.parser.screen().alternate_screen() {
                self.hyperlinks.clear();
            }
            self.capture_scrolled();
        }
    }

    fn decorate_viewport_row(&self, row: u16, mut line: RenderedLine) -> RenderedLine {
        line.links = self.hyperlinks.row_links(usize::from(row)).to_vec();
        line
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
        self.hyperlinks.resize(usize::from(safe_rows));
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
            lines.push(self.decorate_viewport_row(row, self.render_row(row, true)));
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
            let scrolled = new_scroll_suffix(&self.last_window, &window);
            let links = self.hyperlinks.scrolled(scrolled.len());
            for (mut line, links) in scrolled.into_iter().zip(links) {
                line.links = links;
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

        let wrapped = screen.row_wrapped(row);
        let Some(end_col) = last_visible_col else {
            return RenderedLine {
                wrapped,
                ..RenderedLine::default()
            };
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

        RenderedLine {
            runs,
            wrapped,
            links: Vec::new(),
        }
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
        wrapped: false,
        links: Vec::new(),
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

/// Clamps a terminal font size into `[MIN_TERMINAL_FONT_PX, MAX_TERMINAL_FONT_PX]`,
/// falling back to [`TERMINAL_FONT_PX`] for non-finite values.
pub fn clamp_terminal_font_size(size_px: f32) -> f32 {
    if !size_px.is_finite() {
        TERMINAL_FONT_PX
    } else {
        size_px.clamp(MIN_TERMINAL_FONT_PX, MAX_TERMINAL_FONT_PX)
    }
}

/// Computes fallback `(cell_width_px, line_height_px)` proportionally scaled for `font_size_px`.
pub fn terminal_metrics_for_font_size(font_size_px: f32) -> (f32, f32) {
    let clamped = clamp_terminal_font_size(font_size_px);
    let scale = clamped / TERMINAL_FONT_PX;
    let cell_w = (TERMINAL_CELL_WIDTH_PX * scale).max(4.0);
    let line_h = (TERMINAL_LINE_HEIGHT_PX * scale).round().max(12.0);
    (cell_w, line_h)
}

/// Computes fallback `(cell_width_px, line_height_px)` incorporating `font_size_px`,
/// `line_height_multiplier`, and `cell_width_scale`.
///
/// At default preferences (`line_height_multiplier = 1.35`, `cell_width_scale = 1.0`),
/// this returns the exact same metrics as [`terminal_metrics_for_font_size`] so default
/// rendering stays pixel-identical.
pub fn terminal_metrics_for_preferences(
    font_size_px: f32,
    line_height_multiplier: f32,
    cell_width_scale: f32,
) -> (f32, f32) {
    let (base_w, base_h) = terminal_metrics_for_font_size(font_size_px);
    let clamped_lh = crate::preferences::clamp_line_height_multiplier(line_height_multiplier);
    let clamped_cw = crate::preferences::clamp_cell_width_scale(cell_width_scale);
    let lh_ratio = clamped_lh / crate::preferences::DEFAULT_LINE_HEIGHT_MULTIPLIER;
    let cell_w = (base_w * clamped_cw).clamp(4.0, 48.0);
    let line_h = (base_h * lh_ratio).round().max(12.0);
    (cell_w, line_h)
}

/// Columns and rows that fit in a terminal viewport of `width_px` by `height_px` using explicit
/// `cell_width_px` and `line_height_px`.
///
/// Returns `None` when any metric is non-finite/non-positive or the box is smaller than one cell
/// after padding.
pub fn fit_terminal_cells_with_metrics(
    width_px: f32,
    height_px: f32,
    cell_width_px: f32,
    line_height_px: f32,
) -> Option<(u16, u16)> {
    if !width_px.is_finite()
        || !height_px.is_finite()
        || !cell_width_px.is_finite()
        || !line_height_px.is_finite()
        || cell_width_px <= 0.0
        || line_height_px <= 0.0
    {
        return None;
    }
    let inner_w = width_px - TERMINAL_PADDING_PX * 2.0;
    let inner_h = height_px - TERMINAL_PADDING_PX * 2.0;
    if inner_w < cell_width_px || inner_h < line_height_px {
        return None;
    }
    let cols = (inner_w / cell_width_px).floor();
    let rows = (inner_h / line_height_px).floor();
    if cols < 1.0 || rows < 1.0 || cols > f32::from(u16::MAX) || rows > f32::from(u16::MAX) {
        return None;
    }
    Some((cols as u16, rows as u16))
}

/// Columns and rows that fit in a terminal viewport of `width_px` by `height_px`.
///
/// Returns `None` when the box is non-finite or smaller than one cell after padding.
pub fn fit_terminal_cells(width_px: f32, height_px: f32) -> Option<(u16, u16)> {
    fit_terminal_cells_with_metrics(
        width_px,
        height_px,
        TERMINAL_CELL_WIDTH_PX,
        TERMINAL_LINE_HEIGHT_PX,
    )
}

/// Computes vertical scrollbar thumb `(top_px, height_px)` within a track of height `viewport_h`
/// for scrollable content of height `content_h` and GPUI scroll offset `offset_y` (`<= 0.0`).
///
/// Returns `None` when the content does not overflow the viewport.
pub fn compute_scrollbar_thumb(
    viewport_h: f32,
    content_h: f32,
    offset_y: f32,
) -> Option<(f32, f32)> {
    if !viewport_h.is_finite()
        || !content_h.is_finite()
        || !offset_y.is_finite()
        || viewport_h <= 4.0
        || content_h <= viewport_h + 0.5
    {
        return None;
    }
    let max_scroll = (content_h - viewport_h).max(1.0);
    let scrolled = (-offset_y).clamp(0.0, max_scroll);
    let min_thumb = 24.0_f32.min(viewport_h);
    let thumb_h = ((viewport_h / content_h) * viewport_h).clamp(min_thumb, viewport_h);
    let travel = (viewport_h - thumb_h).max(0.0);
    let thumb_top = (scrolled / max_scroll) * travel;
    Some((thumb_top, thumb_h))
}

/// Computes the clamped GPUI scroll offset (`<= 0.0`) that brings `line_idx` comfortably into view.
pub fn compute_scroll_offset_for_line(
    line_idx: usize,
    line_height_px: f32,
    padding_px: f32,
    viewport_h: f32,
    max_offset_y: f32,
) -> f32 {
    if !line_height_px.is_finite()
        || line_height_px <= 0.0
        || !max_offset_y.is_finite()
        || max_offset_y <= 0.0
    {
        return 0.0;
    }
    let line_top = padding_px.max(0.0) + line_idx as f32 * line_height_px;
    let center_bias = if viewport_h.is_finite() && viewport_h > 0.0 {
        viewport_h * 0.4
    } else {
        0.0
    };
    let desired_top = (line_top - center_bias).max(0.0);
    (-desired_top).clamp(-max_offset_y, 0.0)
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

/// Returns `true` if `ch` is a Unicode Box Drawing glyph (`U+2500..=U+257F`).
#[inline]
pub fn is_box_drawing_char(ch: char) -> bool {
    matches!(ch as u32, 0x2500..=0x257F)
}

/// Display column width of a character:
/// - `0` for control characters, combining marks, zero-width joiners, and variation selectors
/// - `1` for ASCII, Box Drawing (`U+2500..=U+257F`), Block Elements, and normal narrow glyphs
/// - `2` for CJK / East Asian Wide / Fullwidth / Hangul / Wide Emoji glyphs
pub fn char_display_width(ch: char) -> usize {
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
    // Box Drawing & Block Elements are always 1 terminal cell wide.
    if matches!(cp, 0x2500..=0x259F) {
        return 1;
    }
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x231A..=0x231B
            | 0x2329..=0x232A
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F004
            | 0x1F0CF
            | 0x1F18E
            | 0x1F191..=0x1F19A
            | 0x1F1E6..=0x1F1FF
            | 0x1F200..=0x1F2FF
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

/// Display column width of a character (alias for [`char_display_width`]).
#[inline]
pub fn char_width_for_col(ch: char) -> usize {
    char_display_width(ch)
}

/// A cell-grid-aligned horizontal segment produced by [`segment_line_for_cell_grid`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellSegment {
    /// UTF-8 text belonging to this segment.
    pub text: String,
    /// Zero-based starting display column on the row.
    pub col_start: usize,
    /// Number of monospace columns occupied by this segment (`1` per ASCII/box-drawing, `2` per CJK/wide emoji).
    pub col_span: usize,
    /// Packed `0xRRGGBB` foreground color.
    pub fg: u32,
    /// Optional packed `0xRRGGBB` cell background color.
    pub bg: Option<u32>,
    /// Bold attribute.
    pub bold: bool,
    /// Dim/faint attribute.
    pub dim: bool,
    /// Active cursor flag.
    pub is_cursor: bool,
    /// When `true`, GPUI pins this segment's width to `col_span * cell_width_px` so mixed
    /// CJK/Emoji/Box-Drawing rows align their table columns pixel-perfectly.
    pub fixed_width: bool,
}

/// Returns `true` when `line` contains any wide glyph (CJK / Fullwidth / Wide Emoji) or
/// Box-Drawing glyph (`U+2500..=U+257F`) whose fallback font advance could drift table columns.
pub fn line_needs_cell_grid_alignment(line: &RenderedLine) -> bool {
    line.runs.iter().any(|run| {
        run.text
            .chars()
            .any(|ch| char_display_width(ch) == 2 || is_box_drawing_char(ch))
    })
}

/// Segments a [`RenderedLine`] for GPUI rendering.
///
/// Pure narrow ASCII rows return one non-fixed-width segment per [`StyledRun`] for zero overhead.
/// Rows containing wide CJK/Emoji or Box-Drawing characters split into exact cell-span segments
/// (`fixed_width = true`) so every narrow run, box-drawing glyph, and 2-column CJK/Emoji cell
/// occupies precisely `col_span * cell_width_px` and Markdown/TUI tables align cleanly.
pub fn segment_line_for_cell_grid(line: &RenderedLine) -> Vec<CellSegment> {
    if line.runs.is_empty() {
        return Vec::new();
    }
    let needs_grid = line_needs_cell_grid_alignment(line);
    if !needs_grid {
        let mut col = 0usize;
        return line
            .runs
            .iter()
            .map(|run| {
                let span: usize = run.text.chars().map(char_display_width).sum();
                let seg = CellSegment {
                    text: run.text.clone(),
                    col_start: col,
                    col_span: span,
                    fg: run.fg,
                    bg: run.bg,
                    bold: run.bold,
                    dim: run.dim,
                    is_cursor: run.is_cursor,
                    fixed_width: false,
                };
                col += span;
                seg
            })
            .collect();
    }

    let mut segments: Vec<CellSegment> = Vec::with_capacity(line.runs.len() * 2);
    let mut col = 0usize;

    for run in &line.runs {
        let mut narrow_buf = String::new();
        let mut narrow_start = col;
        let mut narrow_span = 0usize;
        let mut narrow_is_box = false;

        let flush_narrow =
            |segments: &mut Vec<CellSegment>, buf: &mut String, start: usize, span: &mut usize| {
                if !buf.is_empty() {
                    segments.push(CellSegment {
                        text: std::mem::take(buf),
                        col_start: start,
                        col_span: *span,
                        fg: run.fg,
                        bg: run.bg,
                        bold: run.bold,
                        dim: run.dim,
                        is_cursor: run.is_cursor,
                        fixed_width: true,
                    });
                    *span = 0;
                }
            };

        let mut chars = run.text.chars().peekable();
        while let Some(ch) = chars.next() {
            let w = char_display_width(ch);
            if w == 0 {
                // Attach combining marks / variation selectors to the immediately preceding segment.
                if !narrow_buf.is_empty() {
                    narrow_buf.push(ch);
                } else if let Some(last) = segments.last_mut() {
                    last.text.push(ch);
                } else {
                    narrow_buf.push(ch);
                }
                continue;
            }
            if w == 2 {
                flush_narrow(
                    &mut segments,
                    &mut narrow_buf,
                    narrow_start,
                    &mut narrow_span,
                );
                let mut wide_text = String::with_capacity(ch.len_utf8());
                wide_text.push(ch);
                while let Some(&next_ch) = chars.peek() {
                    if char_display_width(next_ch) == 0 {
                        wide_text.push(chars.next().unwrap_or(next_ch));
                    } else {
                        break;
                    }
                }
                segments.push(CellSegment {
                    text: wide_text,
                    col_start: col,
                    col_span: 2,
                    fg: run.fg,
                    bg: run.bg,
                    bold: run.bold,
                    dim: run.dim,
                    is_cursor: run.is_cursor,
                    fixed_width: true,
                });
                col += 2;
                narrow_start = col;
                continue;
            }

            let ch_is_box = is_box_drawing_char(ch);
            if !narrow_buf.is_empty() && narrow_is_box != ch_is_box {
                flush_narrow(
                    &mut segments,
                    &mut narrow_buf,
                    narrow_start,
                    &mut narrow_span,
                );
            }
            if narrow_buf.is_empty() {
                narrow_start = col;
                narrow_is_box = ch_is_box;
            }
            narrow_buf.push(ch);
            narrow_span += w;
            col += w;
        }

        flush_narrow(
            &mut segments,
            &mut narrow_buf,
            narrow_start,
            &mut narrow_span,
        );
    }

    segments
}

/// A single in-terminal search hit across scrollback + viewport lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    /// Zero-based line index in `TerminalGrid::rendered_lines()`.
    pub line: usize,
    /// Inclusive starting display column.
    pub start_col: usize,
    /// Exclusive ending display column.
    pub end_col: usize,
}

/// Interactive in-terminal scrollback search bar state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TerminalSearchState {
    /// Whether the search bar overlay is visible on the focused terminal pane.
    pub open: bool,
    /// Current search query string.
    pub query: String,
    /// Case-sensitive matching toggle (`false` = case-insensitive by default).
    pub case_sensitive: bool,
    /// Ordered search matches across all scrollback + viewport lines.
    pub matches: Vec<SearchMatch>,
    /// Zero-based index of the currently highlighted active match inside `matches`.
    pub current: usize,
}

impl TerminalSearchState {
    /// Opens the search bar without discarding an existing query.
    pub fn open_bar(&mut self) {
        self.open = true;
    }

    /// Closes the search bar and clears active match highlights.
    pub fn close_bar(&mut self) {
        self.open = false;
        self.matches.clear();
        self.current = 0;
    }

    /// Recomputes `matches` against `lines`. When `reset_current` is `true`, resets `current`
    /// to `0`; otherwise clamps it within bounds.
    pub fn recompute(&mut self, lines: &[RenderedLine], reset_current: bool) {
        self.matches = find_terminal_matches(lines, &self.query, self.case_sensitive);
        if self.matches.is_empty() || reset_current {
            self.current = 0;
        } else if self.current >= self.matches.len() {
            self.current = self.matches.len() - 1;
        }
    }

    /// Advances to the next match (wrapping around) and returns it.
    pub fn next_match(&mut self) -> Option<SearchMatch> {
        if self.matches.is_empty() {
            return None;
        }
        self.current = (self.current + 1) % self.matches.len();
        self.matches.get(self.current).copied()
    }

    /// Moves to the previous match (wrapping around) and returns it.
    pub fn prev_match(&mut self) -> Option<SearchMatch> {
        if self.matches.is_empty() {
            return None;
        }
        self.current = if self.current == 0 {
            self.matches.len() - 1
        } else {
            self.current - 1
        };
        self.matches.get(self.current).copied()
    }

    /// Returns the currently focused match, if any.
    pub fn current_match(&self) -> Option<SearchMatch> {
        self.matches.get(self.current).copied()
    }

    /// Formats the `N / M` match counter label (`"0 / 0"` when no matches).
    pub fn counter_label(&self) -> String {
        if self.matches.is_empty() {
            "0 / 0".to_owned()
        } else {
            format!("{} / {}", self.current + 1, self.matches.len())
        }
    }
}

/// Finds all non-overlapping occurrences of `query` across `lines`, returning display-column
/// coordinates (`start_col..end_col`) that respect wide CJK/Emoji characters and safe UTF-8
/// case-insensitive matching.
pub fn find_terminal_matches(
    lines: &[RenderedLine],
    query: &str,
    case_sensitive: bool,
) -> Vec<SearchMatch> {
    if query.is_empty() || lines.is_empty() {
        return Vec::new();
    }

    let needle = if case_sensitive {
        query.to_owned()
    } else {
        query.to_lowercase()
    };
    if needle.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (line_idx, line) in lines.iter().enumerate() {
        let plain = line_plain_text(line);
        if plain.is_empty() {
            continue;
        }

        // Build searchable string + (byte_offset, col_start, col_end) map for every char.
        let mut searchable = String::with_capacity(plain.len());
        let mut char_cols: Vec<(usize, usize, usize)> = Vec::new();
        let mut col = 0usize;
        for ch in plain.chars() {
            let w = char_display_width(ch);
            let c_start = col;
            let c_end = col + w;
            if case_sensitive {
                char_cols.push((searchable.len(), c_start, c_end));
                searchable.push(ch);
            } else {
                for lc in ch.to_lowercase() {
                    char_cols.push((searchable.len(), c_start, c_end));
                    searchable.push(lc);
                }
            }
            col = c_end;
        }
        if char_cols.is_empty() {
            continue;
        }

        let mut offset = 0usize;
        while offset <= searchable.len() {
            let Some(rel) = searchable[offset..].find(&needle) else {
                break;
            };
            let match_start = offset + rel;
            let match_end = match_start + needle.len();

            let start_idx = char_cols.partition_point(|&(b, _, _)| b < match_start);
            let end_idx = char_cols.partition_point(|&(b, _, _)| b < match_end);
            if start_idx < char_cols.len() && end_idx > start_idx {
                let start_col = char_cols[start_idx].1;
                let end_col = char_cols[end_idx - 1].2;
                if end_col > start_col {
                    out.push(SearchMatch {
                        line: line_idx,
                        start_col,
                        end_col,
                    });
                }
            }
            offset = match_end;
        }
    }

    out
}

/// Applies search match highlights to `line` without breaking UTF-8 character boundaries.
///
/// Non-active matches receive [`SEARCH_MATCH_BG_RGB`]; the active match (`current_idx`) receives
/// bright amber [`SEARCH_CURRENT_BG_RGB`] with high-contrast dark foreground
/// [`SEARCH_CURRENT_FG_RGB`].
pub fn apply_search_highlights(
    line: &RenderedLine,
    line_idx: usize,
    matches: &[SearchMatch],
    current_idx: Option<usize>,
) -> RenderedLine {
    if line.runs.is_empty() || matches.is_empty() {
        return line.clone();
    }

    let line_matches: Vec<(usize, usize, bool)> = matches
        .iter()
        .enumerate()
        .filter(|(_, m)| m.line == line_idx && m.end_col > m.start_col)
        .map(|(idx, m)| (m.start_col, m.end_col, current_idx == Some(idx)))
        .collect();
    if line_matches.is_empty() {
        return line.clone();
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum HitKind {
        None,
        Match,
        Current,
    }

    let classify = |c_start: usize, c_end: usize| -> HitKind {
        let mut kind = HitKind::None;
        for &(m_start, m_end, is_current) in &line_matches {
            if c_start < m_end && c_end > m_start {
                if is_current {
                    return HitKind::Current;
                }
                kind = HitKind::Match;
            }
        }
        kind
    };

    let push_subrun = |out: &mut Vec<StyledRun>, base: &StyledRun, text: String, kind: HitKind| {
        let (fg, bg, is_cursor) = match kind {
            HitKind::None => (base.fg, base.bg, base.is_cursor),
            HitKind::Match => (
                if base.is_cursor {
                    DEFAULT_FG_RGB
                } else {
                    base.fg
                },
                Some(SEARCH_MATCH_BG_RGB),
                false,
            ),
            HitKind::Current => (SEARCH_CURRENT_FG_RGB, Some(SEARCH_CURRENT_BG_RGB), false),
        };
        out.push(StyledRun {
            text,
            fg,
            bg,
            bold: base.bold || matches!(kind, HitKind::Current),
            dim: base.dim && matches!(kind, HitKind::None),
            is_cursor,
        });
    };

    let mut out_runs = Vec::with_capacity(line.runs.len() + line_matches.len() * 2);
    let mut col = 0usize;
    let mut prev_kind = HitKind::None;

    for run in &line.runs {
        let mut cur_buf = String::new();
        let mut cur_kind: Option<HitKind> = None;

        for ch in run.text.chars() {
            let w = char_display_width(ch);
            let c_start = col;
            let c_end = col + w;
            let kind = if w == 0 {
                prev_kind
            } else {
                classify(c_start, c_end)
            };

            if let Some(prev) = cur_kind
                && prev != kind
                && !cur_buf.is_empty()
            {
                push_subrun(&mut out_runs, run, std::mem::take(&mut cur_buf), prev);
            }
            cur_kind = Some(kind);
            cur_buf.push(ch);
            prev_kind = kind;
            col = c_end;
        }

        if let Some(kind) = cur_kind
            && !cur_buf.is_empty()
        {
            push_subrun(&mut out_runs, run, cur_buf, kind);
        }
    }

    RenderedLine {
        runs: out_runs,
        ..RenderedLine::default()
    }
}

/// Pure IME preedit composition state backing GPUI's `EntityInputHandler`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImeCompositionState {
    /// Current unmarked/marked IME preedit string (empty when not composing).
    pub marked_text: String,
    /// Selected UTF-16 code-unit range within `marked_text`.
    pub selected_range: std::ops::Range<usize>,
}

impl ImeCompositionState {
    /// Returns `true` while an active IME preedit composition is in progress.
    pub fn is_composing(&self) -> bool {
        !self.marked_text.is_empty()
    }

    /// Length of `marked_text` in UTF-16 code units.
    pub fn marked_utf16_len(&self) -> usize {
        self.marked_text.encode_utf16().count()
    }

    /// Updates preedit composition text and selected UTF-16 range (`replace_and_mark_text_in_range`).
    pub fn set_marked(
        &mut self,
        new_text: &str,
        new_selected_range: Option<std::ops::Range<usize>>,
    ) {
        self.marked_text.clear();
        self.marked_text.push_str(new_text);
        let utf16_len = self.marked_utf16_len();
        self.selected_range = match new_selected_range {
            Some(range) => {
                let start = range.start.min(utf16_len);
                let end = range.end.clamp(start, utf16_len);
                start..end
            }
            None => utf16_len..utf16_len,
        };
    }

    /// Commits text (`replace_text_in_range`), clearing any active preedit buffer and returning
    /// the committed UTF-8 string.
    pub fn commit(&mut self, committed_text: &str) -> String {
        self.unmark();
        committed_text.to_owned()
    }

    /// Clears the active preedit buffer (`unmark_text` / cancel).
    pub fn unmark(&mut self) {
        self.marked_text.clear();
        self.selected_range = 0..0;
    }

    /// Returns the active marked UTF-16 range (`Some(0..len)` while composing, `None` otherwise).
    pub fn marked_range_utf16(&self) -> Option<std::ops::Range<usize>> {
        let len = self.marked_utf16_len();
        (len > 0).then_some(0..len)
    }

    /// Returns the clamped selected UTF-16 range inside `marked_text`.
    pub fn selected_range_utf16(&self) -> std::ops::Range<usize> {
        let len = self.marked_utf16_len();
        let start = self.selected_range.start.min(len);
        let end = self.selected_range.end.clamp(start, len);
        start..end
    }

    /// Slices `marked_text` by a UTF-16 code-unit range, returning `(text, clamped_range)`.
    pub fn text_for_utf16_range(
        &self,
        range: std::ops::Range<usize>,
    ) -> Option<(String, std::ops::Range<usize>)> {
        let utf16_units: Vec<u16> = self.marked_text.encode_utf16().collect();
        let len = utf16_units.len();
        let start = range.start.min(len);
        let end = range.end.clamp(start, len);
        let slice = String::from_utf16_lossy(&utf16_units[start..end]);
        Some((slice, start..end))
    }
}

/// Classification of a clickable link detected inside terminal output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkKind {
    /// HTTP/HTTPS URL (`https://...` or `http://...`).
    Url,
    /// Local file path with optional `:line` and `:col` (`src/main.rs:42`, `/tmp/foo.ts:10:3`).
    FilePath {
        /// File path portion without `:line[:col]`.
        path: String,
        /// Optional 1-based line number.
        line: Option<u32>,
        /// Optional 1-based column number.
        col: Option<u32>,
    },
    /// Wells session short address (`t1`, `t42`, `local:t3`, `<machine>:t4`).
    SessionAddress {
        /// Optional machine qualifier (`None` for bare `t1`, `Some("local")`, `Some("prod")`).
        machine: Option<String>,
        /// Canonical short session address (`t1`, `t2`, ...).
        address: String,
    },
}

/// A clickable URL or `file:line` link detected on a terminal row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedLink {
    /// Raw matched display text (without surrounding punctuation wrappers).
    pub text: String,
    /// Inclusive starting display column on the row.
    pub start_col: usize,
    /// Exclusive ending display column on the row.
    pub end_col: usize,
    /// Parsed link kind and target payload.
    pub kind: LinkKind,
}

/// Detects clickable `http://` / `https://` URLs and local `path/to/file.ext:line[:col]` links
/// in a single terminal line, trimming trailing punctuation safely.
pub fn detect_links_in_line(text: &str) -> Vec<DetectedLink> {
    let mut links = Vec::new();
    let mut col = 0usize;
    let mut chars = text.char_indices().peekable();

    while let Some(&(byte_start, ch)) = chars.peek() {
        if ch.is_whitespace() {
            col += char_display_width(ch);
            chars.next();
            continue;
        }

        let token_start_col = col;
        let mut byte_end = byte_start;
        while let Some(&(idx, c)) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            col += char_display_width(c);
            byte_end = idx + c.len_utf8();
            chars.next();
        }

        let raw_token = &text[byte_start..byte_end];
        if let Some(link) = parse_link_token(raw_token, token_start_col) {
            links.push(link);
        }
    }

    links
}

fn parse_link_token(raw_token: &str, token_start_col: usize) -> Option<DetectedLink> {
    // Strip leading wrapper punctuation (`(`, `[`, `<`, `'`, `"`, `` ` ``).
    let mut start_bytes = 0usize;
    let mut start_col = token_start_col;
    for (idx, ch) in raw_token.char_indices() {
        if matches!(ch, '(' | '[' | '<' | '\'' | '"' | '`') {
            start_bytes = idx + ch.len_utf8();
            start_col += char_display_width(ch);
        } else {
            break;
        }
    }
    let (trimmed_front, start_col) = skip_to_embedded_url(&raw_token[start_bytes..], start_col);
    if trimmed_front.is_empty() {
        return None;
    }

    // Trim trailing punctuation while keeping balanced `)` / `]` inside URLs.
    let mut end_bytes = trimmed_front.len();
    while end_bytes > 0 {
        let slice = &trimmed_front[..end_bytes];
        let Some(last_ch) = slice.chars().next_back() else {
            break;
        };
        let should_trim = match last_ch {
            '.' | ',' | ';' | '!' | '?' | '\'' | '"' | '`' | '>' => true,
            c if is_box_drawing_char(c) => true,
            ':' => !slice.ends_with("://"),
            ')' => {
                let opens = slice.chars().filter(|&c| c == '(').count();
                let closes = slice.chars().filter(|&c| c == ')').count();
                closes > opens
            }
            ']' => {
                let opens = slice.chars().filter(|&c| c == '[').count();
                let closes = slice.chars().filter(|&c| c == ']').count();
                closes > opens
            }
            _ => false,
        };
        if should_trim {
            end_bytes -= last_ch.len_utf8();
        } else {
            break;
        }
    }

    let candidate = &trimmed_front[..end_bytes];
    if candidate.is_empty() {
        return None;
    }
    let width: usize = candidate.chars().map(char_display_width).sum();
    let end_col = start_col + width;

    if let Some(rest) = candidate
        .strip_prefix("https://")
        .or_else(|| candidate.strip_prefix("http://"))
    {
        if rest.is_empty() || rest.starts_with('/') {
            return None;
        }
        return Some(DetectedLink {
            text: candidate.to_owned(),
            start_col,
            end_col,
            kind: LinkKind::Url,
        });
    }

    // Match local `path/to/file.rs:123` or `path/to/file.rs:123:45`.
    if let Some((path, line, col_num)) = parse_file_line_reference(candidate) {
        return Some(DetectedLink {
            text: candidate.to_owned(),
            start_col,
            end_col,
            kind: LinkKind::FilePath {
                path,
                line: Some(line),
                col: col_num,
            },
        });
    }

    // Match wells session short addresses (`t1`, `t42`, `local:t7`, `prod:t2`).
    if let Some((machine, address)) = crate::address::parse_session_address_token(candidate) {
        return Some(DetectedLink {
            text: candidate.to_owned(),
            start_col,
            end_col,
            kind: LinkKind::SessionAddress {
                machine: machine.map(str::to_owned),
                address: address.to_owned(),
            },
        });
    }

    None
}

fn skip_to_embedded_url(token: &str, start_col: usize) -> (&str, usize) {
    let embedded = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| token.find(scheme))
        .min()
        .filter(|&idx| idx > 0);
    match embedded {
        Some(idx) => {
            let skipped: usize = token[..idx].chars().map(char_display_width).sum();
            (&token[idx..], start_col + skipped)
        }
        None => (token, start_col),
    }
}

fn parse_file_line_reference(candidate: &str) -> Option<(String, u32, Option<u32>)> {
    if candidate.contains("://") {
        return None;
    }
    let parts: Vec<&str> = candidate.rsplitn(3, ':').collect();
    let (path_part, line_str, col_str) = match parts.as_slice() {
        [last, prev, head]
            if last.chars().all(|c| c.is_ascii_digit())
                && !last.is_empty()
                && prev.chars().all(|c| c.is_ascii_digit())
                && !prev.is_empty() =>
        {
            (*head, *prev, Some(*last))
        }
        [last, head] | [last, head, ..]
            if last.chars().all(|c| c.is_ascii_digit()) && !last.is_empty() =>
        {
            let head_full = candidate.strip_suffix(&format!(":{last}"))?;
            (head_full, *last, None)
        }
        _ => return None,
    };

    if path_part.is_empty() || path_part.chars().all(|c| c.is_ascii_digit() || c == ':') {
        return None;
    }
    // Must look like a file path (contains `/` or a plausible `.ext` suffix).
    let looks_like_file = path_part.contains('/')
        || path_part.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && !ext.is_empty()
                && ext.len() <= 10
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
        });
    if !looks_like_file {
        return None;
    }

    let line: u32 = line_str.parse().ok().filter(|&n| n > 0)?;
    let col = match col_str {
        Some(c) => Some(c.parse::<u32>().ok().filter(|&n| n > 0)?),
        None => None,
    };
    Some((path_part.to_owned(), line, col))
}

/// Finds the clickable link intersecting display column `col` on `line`, if any.
pub fn link_at_column(line: &RenderedLine, col: usize) -> Option<DetectedLink> {
    let plain = line_plain_text(line);
    detect_links_in_line(&plain)
        .into_iter()
        .find(|link| col >= link.start_col && col < link.end_col)
}

/// Resolves a [`DetectedLink`] into a launchable URL, filesystem path, or session address.
pub fn resolve_link_target(link: &DetectedLink, session_cwd: Option<&str>) -> String {
    match &link.kind {
        LinkKind::Url | LinkKind::SessionAddress { .. } => link.text.clone(),
        LinkKind::FilePath { path, .. } => {
            if path.starts_with('/') || path.starts_with('~') {
                path.clone()
            } else if let Some(cwd) = session_cwd.filter(|cwd| !cwd.is_empty()) {
                std::path::Path::new(cwd)
                    .join(path)
                    .to_string_lossy()
                    .into_owned()
            } else {
                path.clone()
            }
        }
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

    RenderedLine {
        runs: out_runs,
        ..RenderedLine::default()
    }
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
    encode_keystroke_with_shift(key, key_char, false, ctrl, alt, cmd)
}

/// Encodes a GPUI keystroke into raw PTY stdin bytes, supporting `Shift+Enter` CSI u (`\x1b[13;2u`)
/// so Claude Code / Codex / modern TUIs insert a newline instead of submitting.
///
/// Plain `Enter` continues to emit `\r`. Returns `None` for macOS `Cmd` shortcuts (`cmd == true`).
pub fn encode_keystroke_with_shift(
    key: &str,
    key_char: Option<&str>,
    shift: bool,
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
        "enter" | "return" if shift && !alt => return Some(b"\x1b[13;2u".to_vec()),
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

    #[test]
    fn f31_search_matches_scrollback_and_viewport_ascii_cjk_case_wrap_and_highlights() {
        let mut grid = TerminalGrid::new(40, 3);
        grid.feed(b"Alpha beta alpha\r\n");
        grid.feed("中文測試 ALPHA 關鍵字\r\n".as_bytes());
        grid.feed(b"Line three\r\n");
        grid.feed(b"Line four alpha\r\n");
        grid.feed(b"Line five");

        let lines = grid.rendered_lines();
        assert!(lines.len() > 3, "should include scrollback + viewport");

        // Empty query returns zero matches.
        assert!(find_terminal_matches(&lines, "", false).is_empty());

        // Case-insensitive search finds matches in both scrollback and viewport.
        let mut search = TerminalSearchState::default();
        search.open_bar();
        search.query = "alpha".to_owned();
        search.recompute(&lines, true);
        assert_eq!(search.matches.len(), 4);
        assert_eq!(search.counter_label(), "1 / 4");
        // Verify CJK line column offset: '中'(0..2) '文'(2..4) '測'(4..6) '試'(6..8) ' '(8..9) 'ALPHA'(9..14)
        let cjk_match = search.matches[2];
        assert_eq!(cjk_match.line, 1);
        assert_eq!(cjk_match.start_col, 9);
        assert_eq!(cjk_match.end_col, 14);

        // Next & prev wrap-around.
        assert_eq!(search.next_match(), Some(search.matches[1]));
        assert_eq!(search.counter_label(), "2 / 4");
        assert_eq!(search.next_match(), Some(search.matches[2]));
        assert_eq!(search.next_match(), Some(search.matches[3]));
        assert_eq!(search.next_match(), Some(search.matches[0]));
        assert_eq!(search.counter_label(), "1 / 4");
        assert_eq!(search.prev_match(), Some(search.matches[3]));
        assert_eq!(search.counter_label(), "4 / 4");

        // Case-sensitive search narrows matches.
        search.case_sensitive = true;
        search.recompute(&lines, true);
        assert_eq!(search.matches.len(), 2);

        // CJK search query & highlight splitting without breaking UTF-8.
        search.query = "測試".to_owned();
        search.case_sensitive = false;
        search.recompute(&lines, true);
        assert_eq!(search.matches.len(), 1);
        assert_eq!(search.matches[0].start_col, 4);
        assert_eq!(search.matches[0].end_col, 8);

        let highlighted = apply_search_highlights(&lines[1], 1, &search.matches, Some(0));
        assert_eq!(line_plain_text(&highlighted), line_plain_text(&lines[1]));
        let current_run = highlighted
            .runs
            .iter()
            .find(|r| r.bg == Some(SEARCH_CURRENT_BG_RGB))
            .expect("active search highlight run");
        assert_eq!(current_run.text, "測試");
        assert_eq!(current_run.fg, SEARCH_CURRENT_FG_RGB);

        // Multiple matches on the same line differentiate current vs non-current highlights.
        let multi = find_terminal_matches(&lines, "alpha", false);
        let row0_highlighted = apply_search_highlights(&lines[0], 0, &multi, Some(0));
        assert_eq!(
            row0_highlighted
                .runs
                .iter()
                .filter(|r| r.bg == Some(SEARCH_CURRENT_BG_RGB))
                .count(),
            1
        );
        assert_eq!(
            row0_highlighted
                .runs
                .iter()
                .filter(|r| r.bg == Some(SEARCH_MATCH_BG_RGB))
                .count(),
            1
        );

        // Close clears active matches and resets counter.
        search.close_bar();
        assert!(!search.open);
        assert_eq!(search.counter_label(), "0 / 0");
    }

    #[test]
    fn f31_ime_composition_state_lifecycle_mark_commit_and_cancel() {
        let mut ime = ImeCompositionState::default();
        assert!(!ime.is_composing());
        assert_eq!(ime.marked_range_utf16(), None);
        assert_eq!(ime.selected_range_utf16(), 0..0);

        // Start Zhuyin / Pinyin preedit composition.
        ime.set_marked("ㄋㄧˇㄏㄠˇ", Some(0..3));
        assert!(ime.is_composing());
        let expected_len = "ㄋㄧˇㄏㄠˇ".encode_utf16().count();
        assert_eq!(ime.marked_range_utf16(), Some(0..expected_len));
        assert_eq!(ime.selected_range_utf16(), 0..3);
        assert_eq!(
            ime.text_for_utf16_range(0..3),
            Some(("ㄋㄧˇ".to_owned(), 0..3))
        );

        // Update preedit with emoji (surrogate pair = 2 UTF-16 units) and out-of-bounds range clamp.
        ime.set_marked("你好🚀", Some(0..999));
        assert_eq!(ime.marked_utf16_len(), 4);
        assert_eq!(ime.selected_range_utf16(), 0..4);

        // Commit clears preedit and returns committed UTF-8.
        let committed = ime.commit("你好世界");
        assert_eq!(committed, "你好世界");
        assert!(!ime.is_composing());
        assert_eq!(ime.marked_range_utf16(), None);

        // Unmark / cancel clears preedit cleanly.
        ime.set_marked("にほんご", None);
        assert!(ime.is_composing());
        ime.unmark();
        assert!(!ime.is_composing());
        assert_eq!(ime.marked_range_utf16(), None);
    }

    #[test]
    fn f31_shift_enter_emits_csi_u_while_plain_enter_emits_cr() {
        assert_eq!(
            encode_keystroke_with_shift("enter", None, true, false, false, false),
            Some(b"\x1b[13;2u".to_vec())
        );
        assert_eq!(
            encode_keystroke_with_shift("return", None, true, false, false, false),
            Some(b"\x1b[13;2u".to_vec())
        );
        assert_eq!(
            encode_keystroke_with_shift("enter", None, false, false, false, false),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            encode_keystroke("enter", None, false, false, false),
            Some(b"\r".to_vec())
        );
        // Cmd+Shift+Enter is a window shortcut (ToggleZoomPane), never sent to PTY.
        assert_eq!(
            encode_keystroke_with_shift("enter", None, true, false, false, true),
            None
        );
    }

    #[test]
    fn f31_cjk_box_drawing_emoji_width_and_table_column_alignment() {
        assert_eq!(char_display_width('A'), 1);
        assert_eq!(char_display_width('│'), 1);
        assert_eq!(char_display_width('─'), 1);
        assert_eq!(char_display_width('┌'), 1);
        assert!(is_box_drawing_char('│'));
        assert!(!is_box_drawing_char('|'));
        assert_eq!(char_display_width('階'), 2);
        assert_eq!(char_display_width('段'), 2);
        assert_eq!(char_display_width('🚀'), 2);
        assert_eq!(char_display_width('✅'), 2);
        assert_eq!(char_display_width('\u{FE0F}'), 0);

        // Mixed Chinese & ASCII table rows must sum to identical display column spans.
        let zh_row = plain_rendered_line("│ 階段 │ 項目 │ 狀態 │");
        let en_row = plain_rendered_line("│ Step │ Item │ Done │");
        let ascii_plain = plain_rendered_line("plain ascii log line");

        assert!(line_needs_cell_grid_alignment(&zh_row));
        assert!(line_needs_cell_grid_alignment(&en_row));
        assert!(!line_needs_cell_grid_alignment(&ascii_plain));

        let zh_segs = segment_line_for_cell_grid(&zh_row);
        let en_segs = segment_line_for_cell_grid(&en_row);
        let ascii_segs = segment_line_for_cell_grid(&ascii_plain);

        assert!(zh_segs.iter().all(|s| s.fixed_width));
        assert!(en_segs.iter().all(|s| s.fixed_width));
        assert!(ascii_segs.iter().all(|s| !s.fixed_width));

        let zh_total_cols: usize = zh_segs.iter().map(|s| s.col_span).sum();
        let en_total_cols: usize = en_segs.iter().map(|s| s.col_span).sum();
        assert_eq!(
            zh_total_cols, en_total_cols,
            "Chinese and ASCII table rows must align to the exact same column count"
        );

        // Verify right border '│' starts at the exact same column on both rows!
        let zh_last_border = zh_segs.last().expect("zh right border");
        let en_last_border = en_segs.last().expect("en right border");
        assert_eq!(zh_last_border.text, "│");
        assert_eq!(en_last_border.text, "│");
        assert_eq!(zh_last_border.col_start, en_last_border.col_start);
    }

    #[test]
    fn f31_detect_links_in_line_handles_urls_punctuation_file_lines_and_non_links() {
        let line = "See (https://example.com/docs/intro), https://en.wikipedia.org/wiki/Rust_(programming_language). and crates/wells-app/src/ui.rs:42:7!";
        let links = detect_links_in_line(line);
        assert_eq!(links.len(), 3, "links={links:?}");

        assert_eq!(links[0].text, "https://example.com/docs/intro");
        assert_eq!(links[0].kind, LinkKind::Url);

        assert_eq!(
            links[1].text,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
        assert_eq!(links[1].kind, LinkKind::Url);

        assert_eq!(links[2].text, "crates/wells-app/src/ui.rs:42:7");
        assert_eq!(
            links[2].kind,
            LinkKind::FilePath {
                path: "crates/wells-app/src/ui.rs".to_owned(),
                line: Some(42),
                col: Some(7),
            }
        );

        // Relative file target resolves against session CWD; URL returns unchanged.
        assert_eq!(
            resolve_link_target(&links[0], Some("/tmp/repo")),
            "https://example.com/docs/intro"
        );
        assert_eq!(
            resolve_link_target(&links[2], Some("/tmp/repo")),
            "/tmp/repo/crates/wells-app/src/ui.rs"
        );

        // Hit-test by column on a CJK-prefixed line.
        let cjk_line = plain_rendered_line("錯誤 crates/wells-app/src/main.rs:12 詳情");
        // '錯'(0..2) '誤'(2..4) ' '(4..5) 'crates/...:12'(5..34)
        let hit = link_at_column(&cjk_line, 10).expect("link at col 10");
        assert_eq!(hit.text, "crates/wells-app/src/main.rs:12");
        assert!(link_at_column(&cjk_line, 1).is_none());

        // Non-links (timestamps, bare scheme, plain words) are ignored.
        assert!(detect_links_in_line("12:34:56 https:// foo:bar plain_word").is_empty());
    }

    #[test]
    fn f29_detect_links_in_line_matches_session_addresses_and_rejects_false_positives() {
        let line = "Spawned worker t1, (t42), [local:t7], and `prod:t2`! Done.";
        let links = detect_links_in_line(line);
        assert_eq!(links.len(), 4, "links={links:?}");

        assert_eq!(links[0].text, "t1");
        assert_eq!(
            links[0].kind,
            LinkKind::SessionAddress {
                machine: None,
                address: "t1".to_owned(),
            }
        );

        assert_eq!(links[1].text, "t42");
        assert_eq!(
            links[1].kind,
            LinkKind::SessionAddress {
                machine: None,
                address: "t42".to_owned(),
            }
        );

        assert_eq!(links[2].text, "local:t7");
        assert_eq!(
            links[2].kind,
            LinkKind::SessionAddress {
                machine: Some("local".to_owned()),
                address: "t7".to_owned(),
            }
        );

        assert_eq!(links[3].text, "prod:t2");
        assert_eq!(
            links[3].kind,
            LinkKind::SessionAddress {
                machine: Some("prod".to_owned()),
                address: "t2".to_owned(),
            }
        );

        // False positives must NOT produce SessionAddress links.
        let noise = "test1 utf8 t0 t01 0xt1 a_t1 foo/t1 t1a http://host/t1";
        let noise_links = detect_links_in_line(noise);
        assert_eq!(
            noise_links.len(),
            1,
            "only URL should match: {noise_links:?}"
        );
        assert_eq!(noise_links[0].kind, LinkKind::Url);
        assert_eq!(noise_links[0].text, "http://host/t1");

        // Column hit-testing with wide CJK characters.
        let cjk = plain_rendered_line("背景工作 t3 已就緒");
        // '背'(0..2) '景'(2..4) '工'(4..6) '作'(6..8) ' '(8..9) 't3'(9..11)
        let hit = link_at_column(&cjk, 9).expect("session address at col 9");
        assert_eq!(hit.text, "t3");
        assert_eq!(hit.start_col, 9);
        assert_eq!(hit.end_col, 11);
        assert!(link_at_column(&cjk, 8).is_none());
        assert!(link_at_column(&cjk, 11).is_none());
    }

    #[test]
    fn f31_font_zoom_clamping_metrics_scrollbar_and_clear_screen() {
        assert_eq!(clamp_terminal_font_size(6.0), MIN_TERMINAL_FONT_PX);
        assert_eq!(clamp_terminal_font_size(40.0), MAX_TERMINAL_FONT_PX);
        assert_eq!(clamp_terminal_font_size(f32::NAN), TERMINAL_FONT_PX);
        assert_eq!(clamp_terminal_font_size(16.0), 16.0);

        let (base_w, base_h) = terminal_metrics_for_font_size(TERMINAL_FONT_PX);
        let (big_w, big_h) = terminal_metrics_for_font_size(20.0);
        assert!(big_w > base_w && big_h > base_h);

        let base_cells =
            fit_terminal_cells_with_metrics(1000.0, 600.0, base_w, base_h).expect("base cells");
        let big_cells =
            fit_terminal_cells_with_metrics(1000.0, 600.0, big_w, big_h).expect("big cells");
        assert!(big_cells.0 < base_cells.0 && big_cells.1 < base_cells.1);

        // Scrollbar thumb: hidden when content fits; moves from top (0) to bottom (viewport - thumb_h).
        assert_eq!(compute_scrollbar_thumb(400.0, 350.0, 0.0), None);
        let (top_0, h_0) = compute_scrollbar_thumb(400.0, 1600.0, 0.0).expect("thumb at top");
        assert_eq!(top_0, 0.0);
        assert!((h_0 - 100.0).abs() < 0.1);
        let (top_end, h_end) =
            compute_scrollbar_thumb(400.0, 1600.0, -1200.0).expect("thumb at bottom");
        assert!((top_end + h_end - 400.0).abs() < 0.1);

        // Scroll-to-line helper clamps cleanly within [-max_offset_y, 0.0].
        assert_eq!(
            compute_scroll_offset_for_line(0, 17.0, 12.0, 400.0, 800.0),
            0.0
        );
        let mid = compute_scroll_offset_for_line(30, 17.0, 12.0, 400.0, 800.0);
        assert!((-800.0..0.0).contains(&mid));

        // clear_scrollback_and_screen wipes both scrollback history and visible screen.
        let mut grid = TerminalGrid::new(30, 3);
        for i in 1..=10 {
            grid.feed(format!("hist-{i}\r\n").as_bytes());
        }
        assert!(grid.rendered_lines().len() > 3);
        grid.clear_scrollback_and_screen();
        assert_eq!(grid.rendered_lines().len(), 3);
        assert!(grid.plain_text().trim().is_empty());
    }

    #[test]
    fn f34_terminal_metrics_for_preferences_scales_line_height_and_cell_width() {
        let default_m = terminal_metrics_for_preferences(
            TERMINAL_FONT_PX,
            crate::preferences::DEFAULT_LINE_HEIGHT_MULTIPLIER,
            crate::preferences::DEFAULT_CELL_WIDTH_SCALE,
        );
        assert_eq!(default_m, terminal_metrics_for_font_size(TERMINAL_FONT_PX));

        let (base_w, base_h) = default_m;
        let (tall_w, tall_h) = terminal_metrics_for_preferences(TERMINAL_FONT_PX, 1.8, 1.0);
        assert!((tall_w - base_w).abs() < 0.001);
        assert!(tall_h > base_h);

        let (compact_w, compact_h) = terminal_metrics_for_preferences(TERMINAL_FONT_PX, 1.0, 0.85);
        assert!(compact_w < base_w);
        assert!(compact_h < base_h);

        let (wide_w, wide_h) = terminal_metrics_for_preferences(16.0, 1.5, 1.35);
        assert!(wide_w > base_w);
        assert!(wide_h > base_h);

        // Non-finite inputs recover safely to default metrics.
        assert_eq!(
            terminal_metrics_for_preferences(f32::NAN, f32::INFINITY, f32::NEG_INFINITY),
            default_m
        );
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

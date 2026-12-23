//! High-contrast color themes and terminal ANSI palettes for `wells-app` (`F34`).
//!
//! Black Gold is the desktop default. Midnight remains the terminal engine’s source
//! palette and the reference for the original Metal regression fixture.

use serde::{Deserialize, Serialize};

use crate::terminal::{
    CURSOR_BG_RGB, CURSOR_FG_RGB, DEFAULT_BG_RGB, DEFAULT_FG_RGB, RenderedLine,
    SEARCH_CURRENT_BG_RGB, SEARCH_CURRENT_FG_RGB, SEARCH_MATCH_BG_RGB, SELECTION_BG_RGB,
};

/// Default ANSI 16-color palette matching [`ThemePreset::Midnight`] and `terminal.rs`.
pub const MIDNIGHT_ANSI_16: [u32; 16] = [
    0x484F58, // 0: black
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

/// Built-in desktop & terminal theme presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    /// Original cold-slate dark theme (`#0D1117` canvas, sky-blue accent).
    Midnight,
    /// Arctic bluish-slate Nord palette (`#2E3440` canvas, frost-cyan accent).
    Nord,
    /// Classic precision dark teal Solarized Dark palette (`#002B36` canvas).
    SolarizedDark,
    /// Crisp high-contrast daylight theme (`#F8FAFC` canvas, deep slate ink).
    PaperLight,
    /// Charcoal canvas and warm gold accents inspired by the Wells icon.
    #[default]
    BlackGold,
}

impl ThemePreset {
    /// Ordered list of all built-in theme presets shown in Settings.
    pub const ALL: [Self; 5] = [
        Self::BlackGold,
        Self::Midnight,
        Self::Nord,
        Self::SolarizedDark,
        Self::PaperLight,
    ];

    /// Stable machine-readable identifier used in `preferences.json` and hit targets.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Midnight => "midnight",
            Self::Nord => "nord",
            Self::SolarizedDark => "solarized_dark",
            Self::PaperLight => "paper_light",
            Self::BlackGold => "black_gold",
        }
    }

    /// Human-readable display label shown in Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Midnight => "Midnight",
            Self::Nord => "Nord",
            Self::SolarizedDark => "Solarized Dark",
            Self::PaperLight => "Paper Light",
            Self::BlackGold => "Black Gold",
        }
    }

    /// Returns `true` when this theme uses a light background canvas.
    #[must_use]
    pub const fn is_light(self) -> bool {
        matches!(self, Self::PaperLight)
    }

    /// Parses a theme identifier case-insensitively (accepting `-`, `_`, or spaces).
    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        let normalized: String = raw
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|ch| if ch == '-' || ch == ' ' { '_' } else { ch })
            .collect();
        match normalized.as_str() {
            "default" => Some(Self::default()),
            "midnight" | "dark" => Some(Self::Midnight),
            "nord" => Some(Self::Nord),
            "solarized_dark" | "solarized" => Some(Self::SolarizedDark),
            "paper_light" | "paper" | "light" => Some(Self::PaperLight),
            "black_gold" => Some(Self::BlackGold),
            _ => None,
        }
    }

    /// Resolves the complete semantic [`ThemePalette`] for this preset.
    #[must_use]
    pub const fn palette(self) -> ThemePalette {
        match self {
            Self::Midnight => MIDNIGHT_PALETTE,
            Self::Nord => NORD_PALETTE,
            Self::SolarizedDark => SOLARIZED_DARK_PALETTE,
            Self::PaperLight => PAPER_LIGHT_PALETTE,
            Self::BlackGold => BLACK_GOLD_PALETTE,
        }
    }
}

/// Complete semantic UI and terminal color palette for a [`ThemePreset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    /// Primary application canvas background (`0xRRGGBB`).
    pub bg_canvas: u32,
    /// Secondary chrome / sidebar surface background (`0xRRGGBB`).
    pub bg_surface: u32,
    /// Elevated panels, modals, and pane headers (`0xRRGGBB`).
    pub bg_elevated: u32,
    /// Hover surface fill for interactive rows/buttons (`0xRRGGBB`).
    pub bg_hover: u32,
    /// Active/selected surface fill (`0xRRGGBB`).
    pub bg_active: u32,
    /// Text inputs, badges, and recessed containers (`0xRRGGBB`).
    pub bg_input: u32,
    /// Primary structural border color (`0xRRGGBB`).
    pub border: u32,
    /// Subtle hairlines and inner separators (`0xRRGGBB`).
    pub border_subtle: u32,
    /// Primary high-contrast body text (`0xRRGGBB`).
    pub text_primary: u32,
    /// Secondary descriptive text (`0xRRGGBB`).
    pub text_secondary: u32,
    /// Muted helper/caption text (`0xRRGGBB`).
    pub text_muted: u32,
    /// Primary brand/focus accent (`0xRRGGBB`).
    pub accent: u32,
    /// Attention / warning accent (`0xRRGGBB`).
    pub accent_amber: u32,
    /// Error / destructive accent (`0xRRGGBB`).
    pub accent_red: u32,
    /// Success / completed accent (`0xRRGGBB`).
    pub accent_emerald: u32,
    /// Lead badge / highlight gold accent (`0xRRGGBB`).
    pub accent_gold: u32,
    /// "Needs you" highlight on the Radar and the team sidebar (`0xRRGGBB`).
    pub accent_attention: u32,
    /// Terminal viewport background (`0xRRGGBB`).
    pub terminal_bg: u32,
    /// Default terminal cell foreground (`0xRRGGBB`).
    pub terminal_fg: u32,
    /// Active terminal cursor block fill (`0xRRGGBB`).
    pub cursor_bg: u32,
    /// Active terminal cursor text foreground (`0xRRGGBB`).
    pub cursor_fg: u32,
    /// Terminal text selection background (`0xRRGGBB`).
    pub selection_bg: u32,
    /// Non-active terminal search match highlight background (`0xRRGGBB`).
    pub search_match_bg: u32,
    /// Current terminal search match highlight background (`0xRRGGBB`).
    pub search_current_bg: u32,
    /// Current terminal search match highlight foreground (`0xRRGGBB`).
    pub search_current_fg: u32,
    /// Modal overlay backdrop scrim (`0xRRGGBBAA`).
    pub overlay_scrim: u32,
    /// Standard 16-color ANSI palette (`0..=15`) tuned for this theme.
    pub ansi_16: [u32; 16],
}

impl ThemePalette {
    /// Translucent action backgrounds use a deeper sky blue than text in legacy chrome.
    pub(crate) fn sky_tint(&self, alpha: u8) -> u32 {
        let color = if self.accent == MIDNIGHT_PALETTE.accent {
            0x38BDF8
        } else {
            self.accent
        };
        (color << 8) | u32::from(alpha)
    }
}

/// Original cold-slate palette (`ThemePreset::Midnight`).
pub const MIDNIGHT_PALETTE: ThemePalette = ThemePalette {
    bg_canvas: DEFAULT_BG_RGB, // #0D1117
    bg_surface: 0x0C1520,
    bg_elevated: 0x101B29,
    bg_hover: 0x1B2433,
    bg_active: 0x143043,
    bg_input: 0x0F1520,
    border: 0x212836,
    border_subtle: 0x1B2230,
    text_primary: DEFAULT_FG_RGB, // #E6EDF3
    text_secondary: 0x98AABC,
    text_muted: 0x6E7681,
    accent: 0x66D6FF,
    accent_amber: 0xF59E0B,
    accent_red: 0xF87171,
    accent_emerald: 0x34D399,
    accent_gold: 0xFBBF24,
    accent_attention: 0x4F8CFF,
    terminal_bg: DEFAULT_BG_RGB,
    terminal_fg: DEFAULT_FG_RGB,
    cursor_bg: CURSOR_BG_RGB,
    cursor_fg: CURSOR_FG_RGB,
    selection_bg: SELECTION_BG_RGB,
    search_match_bg: SEARCH_MATCH_BG_RGB,
    search_current_bg: SEARCH_CURRENT_BG_RGB,
    search_current_fg: SEARCH_CURRENT_FG_RGB,
    overlay_scrim: 0x05080ECC,
    ansi_16: MIDNIGHT_ANSI_16,
};

/// Ink black, ivory and gold inspired by the Wells icon.
pub const BLACK_GOLD_PALETTE: ThemePalette = ThemePalette {
    bg_canvas: 0x0E1010,
    bg_surface: 0x121413,
    bg_elevated: 0x191B1A,
    bg_hover: 0x343530,
    bg_active: 0x423929,
    bg_input: 0x121413,
    border: 0x494B47,
    border_subtle: 0x353835,
    text_primary: 0xF5F1E9,
    text_secondary: 0xC7C7BF,
    text_muted: 0xABA99F,
    accent: 0xEAD6A8,
    accent_amber: 0xFFB65B,
    accent_red: 0xFF9187,
    accent_emerald: 0x8FD4AD,
    accent_gold: 0xFFDF8D,
    accent_attention: 0x7FA8FF,
    terminal_bg: 0x0E1010,
    terminal_fg: 0xF5F1E9,
    cursor_bg: 0xF0DFB9,
    cursor_fg: 0x0E1010,
    selection_bg: 0x57482D,
    search_match_bg: 0x684719,
    search_current_bg: 0xFFDF8D,
    search_current_fg: 0x171918,
    overlay_scrim: 0x0F100FCC,
    ansi_16: [
        0x62665F, 0xFF9187, 0x8FD4AD, 0xEAC578, 0x93BDEA, 0xD6A9DE, 0x85D0CE, 0xD9D6CF, 0xABA99F,
        0xFFB0A4, 0xB0E8C2, 0xFFDF8D, 0xB9D8FA, 0xEFC9FA, 0xAAF0ED, 0xFFF7E6,
    ],
};

/// Arctic frost dark palette (`ThemePreset::Nord`).
pub const NORD_PALETTE: ThemePalette = ThemePalette {
    bg_canvas: 0x2E3440,
    bg_surface: 0x272C36,
    bg_elevated: 0x3B4252,
    bg_hover: 0x434C5E,
    bg_active: 0x354B5E,
    bg_input: 0x2B303B,
    border: 0x4C566A,
    border_subtle: 0x434C5E,
    text_primary: 0xECEFF4,
    text_secondary: 0xD8DEE9,
    text_muted: 0x9AA5B8,
    accent: 0x88C0D0,
    accent_amber: 0xEBCB8B,
    accent_red: 0xBF616A,
    accent_emerald: 0xA3BE8C,
    accent_gold: 0xEBCB8B,
    accent_attention: 0x81A1C1,
    terminal_bg: 0x2E3440,
    terminal_fg: 0xECEFF4,
    cursor_bg: 0x88C0D0,
    cursor_fg: 0x2E3440,
    selection_bg: 0x434C5E,
    search_match_bg: 0x5E5233,
    search_current_bg: 0xEBCB8B,
    search_current_fg: 0x2E3440,
    overlay_scrim: 0x161920CC,
    ansi_16: [
        0x3B4252, // 0: black
        0xBF616A, // 1: red
        0xA3BE8C, // 2: green
        0xEBCB8B, // 3: yellow
        0x81A1C1, // 4: blue
        0xB48EAD, // 5: magenta
        0x88C0D0, // 6: cyan
        0xE5E9F0, // 7: white
        0x4C566A, // 8: bright black
        0xD06F79, // 9: bright red
        0xB1D196, // 10: bright green
        0xF0D399, // 11: bright yellow
        0x88C0D0, // 12: bright blue
        0xC89EC2, // 13: bright magenta
        0x8FBCBB, // 14: bright cyan
        0xECEFF4, // 15: bright white
    ],
};

/// Precision Solarized Dark palette (`ThemePreset::SolarizedDark`).
pub const SOLARIZED_DARK_PALETTE: ThemePalette = ThemePalette {
    bg_canvas: 0x002B36,
    bg_surface: 0x073642,
    bg_elevated: 0x0A3D4A,
    bg_hover: 0x114957,
    bg_active: 0x135362,
    bg_input: 0x00232C,
    border: 0x1C5563,
    border_subtle: 0x134452,
    text_primary: 0xEEE8D5,
    text_secondary: 0x93A1A1,
    text_muted: 0x657B83,
    accent: 0x2AA198,
    accent_amber: 0xB58900,
    accent_red: 0xDC322F,
    accent_emerald: 0x859900,
    accent_gold: 0xCB4B16,
    accent_attention: 0x268BD2,
    terminal_bg: 0x002B36,
    terminal_fg: 0xEEE8D5,
    cursor_bg: 0x2AA198,
    cursor_fg: 0x002B36,
    selection_bg: 0x1C5563,
    search_match_bg: 0x524510,
    search_current_bg: 0xB58900,
    search_current_fg: 0x002B36,
    overlay_scrim: 0x00141ACC,
    ansi_16: [
        0x073642, // 0: black
        0xDC322F, // 1: red
        0x859900, // 2: green
        0xB58900, // 3: yellow
        0x268BD2, // 4: blue
        0xD33682, // 5: magenta
        0x2AA198, // 6: cyan
        0xEEE8D5, // 7: white
        0x586E75, // 8: bright black
        0xCB4B16, // 9: bright red
        0x93A1A1, // 10: bright green
        0xD8A820, // 11: bright yellow
        0x55A4E0, // 12: bright blue
        0x6C71C4, // 13: bright magenta
        0x48C2B8, // 14: bright cyan
        0xFDF6E3, // 15: bright white
    ],
};

/// High-contrast daylight paper palette (`ThemePreset::PaperLight`).
pub const PAPER_LIGHT_PALETTE: ThemePalette = ThemePalette {
    bg_canvas: 0xF8FAFC,
    bg_surface: 0xF1F5F9,
    bg_elevated: 0xFFFFFF,
    bg_hover: 0xE2E8F0,
    bg_active: 0xDBEAFE,
    bg_input: 0xF1F5F9,
    border: 0xCBD5E1,
    border_subtle: 0xE2E8F0,
    text_primary: 0x0F172A,
    text_secondary: 0x334155,
    text_muted: 0x64748B,
    accent: 0x0369A1,
    accent_amber: 0xB45309,
    accent_red: 0xDC2626,
    accent_emerald: 0x047857,
    accent_gold: 0xB45309,
    accent_attention: 0x2563EB,
    terminal_bg: 0xFFFFFF,
    terminal_fg: 0x0F172A,
    cursor_bg: 0x0369A1,
    cursor_fg: 0xFFFFFF,
    selection_bg: 0xBFDBFE,
    search_match_bg: 0xFEF08A,
    search_current_bg: 0xF59E0B,
    search_current_fg: 0x0F172A,
    overlay_scrim: 0x0F172A66,
    ansi_16: [
        0x1E293B, // 0: black
        0xB91C1C, // 1: red
        0x15803D, // 2: green
        0xA16207, // 3: yellow
        0x1D4ED8, // 4: blue
        0x7E22CE, // 5: magenta
        0x0E7490, // 6: cyan
        0x475569, // 7: white
        0x64748B, // 8: bright black
        0xDC2626, // 9: bright red
        0x16A34A, // 10: bright green
        0xCA8A04, // 11: bright yellow
        0x2563EB, // 12: bright blue
        0x9333EA, // 13: bright magenta
        0x0891B2, // 14: bright cyan
        0x0F172A, // 15: bright white
    ],
};

/// Computes the WCAG 2.1 relative luminance (`0.0..=1.0`) for a packed `0xRRGGBB` color.
#[must_use]
pub fn relative_luminance(rgb: u32) -> f64 {
    let channel = |shift: u32| -> f64 {
        let s = f64::from((rgb >> shift) & 0xFF) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// Computes the WCAG 2.1 contrast ratio (`1.0..=21.0`) between two packed `0xRRGGBB` colors.
#[must_use]
pub fn contrast_ratio(a: u32, b: u32) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Remaps a terminal color emitted under the default Midnight palette into `palette`.
///
/// Returns `rgb` unchanged when `palette` is [`MIDNIGHT_PALETTE`] or `rgb` is an explicit
/// TrueColor / 256-cube color outside the default semantic / ANSI-16 slots.
#[must_use]
pub fn remap_terminal_color(rgb: u32, palette: &ThemePalette) -> u32 {
    if *palette == MIDNIGHT_PALETTE {
        return rgb;
    }
    if rgb == DEFAULT_FG_RGB {
        return palette.terminal_fg;
    }
    if rgb == DEFAULT_BG_RGB {
        return palette.terminal_bg;
    }
    if rgb == CURSOR_BG_RGB {
        return palette.cursor_bg;
    }
    if rgb == CURSOR_FG_RGB {
        return palette.cursor_fg;
    }
    for (idx, &midnight_ansi) in MIDNIGHT_ANSI_16.iter().enumerate() {
        if rgb == midnight_ansi {
            return palette.ansi_16[idx];
        }
    }
    rgb
}

/// Remaps a [`RenderedLine`] (including cached scrollback rows) to match `palette`.
///
/// Zero-copy pass-through when `palette` is [`MIDNIGHT_PALETTE`].
#[must_use]
pub fn remap_rendered_line(mut line: RenderedLine, palette: &ThemePalette) -> RenderedLine {
    if *palette == MIDNIGHT_PALETTE {
        return line;
    }
    for run in &mut line.runs {
        if run.is_cursor {
            run.fg = palette.cursor_fg;
            run.bg = Some(palette.cursor_bg);
        } else {
            run.fg = remap_terminal_color(run.fg, palette);
            run.bg = run.bg.map(|bg| remap_terminal_color(bg, palette));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{StyledRun, indexed_color_to_rgb};

    #[test]
    fn midnight_palette_matches_legacy_constants_identically() {
        let p = ThemePreset::Midnight.palette();
        assert_eq!(p.bg_canvas, DEFAULT_BG_RGB);
        assert_eq!(p.terminal_bg, DEFAULT_BG_RGB);
        assert_eq!(p.text_primary, DEFAULT_FG_RGB);
        assert_eq!(p.terminal_fg, DEFAULT_FG_RGB);
        assert_eq!(p.cursor_bg, CURSOR_BG_RGB);
        assert_eq!(p.cursor_fg, CURSOR_FG_RGB);
        assert_eq!(p.selection_bg, SELECTION_BG_RGB);
        assert_eq!(p.search_match_bg, SEARCH_MATCH_BG_RGB);
        assert_eq!(p.search_current_bg, SEARCH_CURRENT_BG_RGB);
        assert_eq!(p.search_current_fg, SEARCH_CURRENT_FG_RGB);
        for i in 0..16u8 {
            assert_eq!(p.ansi_16[usize::from(i)], indexed_color_to_rgb(i));
        }
    }

    #[test]
    fn all_theme_presets_have_distinct_palettes_and_wcag_aa_contrast() {
        for preset in ThemePreset::ALL {
            let p = preset.palette();
            let body_ratio = contrast_ratio(p.text_primary, p.bg_canvas);
            assert!(
                body_ratio >= 7.0,
                "{preset:?} body contrast too low: {body_ratio:.2}"
            );
            let term_ratio = contrast_ratio(p.terminal_fg, p.terminal_bg);
            assert!(
                term_ratio >= 7.0,
                "{preset:?} terminal contrast too low: {term_ratio:.2}"
            );
            let cursor_ratio = contrast_ratio(p.cursor_fg, p.cursor_bg);
            assert!(
                cursor_ratio >= 4.5,
                "{preset:?} cursor contrast too low: {cursor_ratio:.2}"
            );
            let search_ratio = contrast_ratio(p.search_current_fg, p.search_current_bg);
            assert!(
                search_ratio >= 4.5,
                "{preset:?} search highlight contrast too low: {search_ratio:.2}"
            );
            let surface_text_ratio = contrast_ratio(p.text_primary, p.bg_elevated);
            assert!(
                surface_text_ratio >= 5.0,
                "{preset:?} elevated surface contrast too low: {surface_text_ratio:.2}"
            );
        }

        // Every preset has a distinct terminal canvas color.
        let mut seen = std::collections::HashSet::new();
        for preset in ThemePreset::ALL {
            assert!(
                seen.insert(preset.palette().terminal_bg),
                "duplicate terminal_bg for {preset:?}"
            );
        }
    }

    #[test]
    fn black_gold_has_readable_highlights_and_keeps_terminal_color_roles() {
        let p = ThemePreset::BlackGold.palette();
        assert_eq!(p.bg_canvas, 0x0E1010);
        assert_eq!(p.terminal_bg, p.bg_canvas);
        assert_eq!(p.cursor_fg, p.bg_canvas);
        assert_eq!(p.bg_surface, 0x121413);
        assert_eq!(p.bg_elevated, 0x191B1A);
        assert_eq!(p.accent, 0xEAD6A8);
        assert_eq!(p.terminal_fg, 0xF5F1E9);
        assert_eq!(
            ThemePreset::from_str_lossy("Black-Gold"),
            Some(ThemePreset::BlackGold)
        );
        assert_eq!(ThemePreset::default(), ThemePreset::BlackGold);
        assert_eq!(ThemePreset::ALL[0], ThemePreset::default());
        for (fg, bg) in [
            (p.accent, p.bg_active),
            (p.text_muted, p.bg_elevated),
            (p.terminal_fg, p.selection_bg),
            (p.terminal_fg, p.search_match_bg),
        ] {
            assert!(contrast_ratio(fg, bg) >= 4.5);
        }
        assert_eq!(remap_terminal_color(MIDNIGHT_ANSI_16[3], &p), p.ansi_16[3]);
        assert_eq!(remap_terminal_color(0x123456, &p), 0x123456);
    }

    #[test]
    fn theme_preset_lossy_parsing_and_id_round_trip() {
        for preset in ThemePreset::ALL {
            assert_eq!(ThemePreset::from_str_lossy(preset.id()), Some(preset));
            assert_eq!(ThemePreset::from_str_lossy(preset.label()), Some(preset));
        }
        assert_eq!(
            ThemePreset::from_str_lossy("solarized-dark"),
            Some(ThemePreset::SolarizedDark)
        );
        assert_eq!(
            ThemePreset::from_str_lossy("PAPER-LIGHT"),
            Some(ThemePreset::PaperLight)
        );
        assert_eq!(ThemePreset::from_str_lossy("neon_unknown"), None);
    }

    #[test]
    fn remap_rendered_line_preserves_midnight_and_recolors_other_themes() {
        let line = RenderedLine {
            runs: vec![
                StyledRun {
                    text: "hello ".to_owned(),
                    fg: DEFAULT_FG_RGB,
                    bg: None,
                    bold: false,
                    dim: false,
                    is_cursor: false,
                },
                StyledRun {
                    text: "err".to_owned(),
                    fg: MIDNIGHT_ANSI_16[1],
                    bg: Some(0x123456),
                    bold: true,
                    dim: false,
                    is_cursor: false,
                },
                StyledRun {
                    text: " ".to_owned(),
                    fg: CURSOR_FG_RGB,
                    bg: Some(CURSOR_BG_RGB),
                    bold: false,
                    dim: false,
                    is_cursor: true,
                },
            ],
            ..RenderedLine::default()
        };

        assert_eq!(
            remap_rendered_line(line.clone(), &ThemePreset::Midnight.palette()),
            line
        );

        let light = ThemePreset::PaperLight.palette();
        let remapped = remap_rendered_line(line, &light);
        assert_eq!(remapped.runs[0].fg, light.terminal_fg);
        assert_eq!(remapped.runs[1].fg, light.ansi_16[1]);
        assert_eq!(remapped.runs[1].bg, Some(0x123456));
        assert_eq!(remapped.runs[2].fg, light.cursor_fg);
        assert_eq!(remapped.runs[2].bg, Some(light.cursor_bg));
    }
}

//! Persistent user preferences, validation, live-preview session state, and attention
//! sound/notification dispatch for `wells-app` (`F34`).
//!
//! Preferences are persisted atomically to `~/.config/wells/preferences.json` (overridable
//! via `WELLS_PREFERENCES_PATH` for hermetic testing). Malformed or out-of-range files never
//! crash the application: safe clamped/default values are loaded with a non-fatal
//! [`PreferencesLoadWarning`], and the broken file is left untouched on disk until the user
//! explicitly clicks **Save**.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wells_core::{ENV_WELLS_DISABLE_NOTIFICATIONS, escape_applescript_string};
use wells_protocol::AgentState;

use crate::terminal::{
    MAX_TERMINAL_FONT_PX, MIN_TERMINAL_FONT_PX, TERMINAL_FONT_PX, clamp_terminal_font_size,
};
use crate::theme::ThemePreset;

/// Environment variable overriding the `preferences.json` path (used in hermetic tests).
pub const ENV_WELLS_PREFERENCES_PATH: &str = "WELLS_PREFERENCES_PATH";

/// Current JSON schema version for `preferences.json`.
pub const PREFERENCES_SCHEMA_VERSION: u32 = 1;

/// Sentinel font-family value selecting automatic Nerd Font / monospace resolution.
pub const DEFAULT_FONT_FAMILY: &str = "Auto (Nerd Font)";

/// Built-in font family presets shown in Settings -> Appearance.
pub const FONT_FAMILY_PRESETS: &[&str] = &[
    DEFAULT_FONT_FAMILY,
    "JetBrainsMono Nerd Font Mono",
    "SF Mono",
    "Menlo",
    "MesloLGS NF",
];

/// Default terminal font size in logical pixels (`13.0`).
pub const DEFAULT_FONT_SIZE_PX: f32 = TERMINAL_FONT_PX;
/// Minimum allowed terminal font size in logical pixels (`10.0`).
pub const MIN_FONT_SIZE_PX: f32 = MIN_TERMINAL_FONT_PX;
/// Maximum allowed terminal font size in logical pixels (`24.0`).
pub const MAX_FONT_SIZE_PX: f32 = MAX_TERMINAL_FONT_PX;

/// Default terminal line-height multiplier (`1.35`).
pub const DEFAULT_LINE_HEIGHT_MULTIPLIER: f32 = 1.35;
/// Minimum allowed line-height multiplier (`1.0`).
pub const MIN_LINE_HEIGHT_MULTIPLIER: f32 = 1.0;
/// Maximum allowed line-height multiplier (`2.0`).
pub const MAX_LINE_HEIGHT_MULTIPLIER: f32 = 2.0;
/// Step increment for line-height controls in Settings (`0.05`).
pub const LINE_HEIGHT_STEP: f32 = 0.05;

/// Default character / cell width scale (`1.0`).
pub const DEFAULT_CELL_WIDTH_SCALE: f32 = 1.0;
/// Minimum allowed character / cell width scale (`0.85`).
pub const MIN_CELL_WIDTH_SCALE: f32 = 0.85;
/// Maximum allowed character / cell width scale (`1.35`).
pub const MAX_CELL_WIDTH_SCALE: f32 = 1.35;
/// Step increment for character width scale controls in Settings (`0.05`).
pub const CELL_WIDTH_STEP: f32 = 0.05;

/// Default scroll wheel sensitivity in lines per wheel tick (`3`).
pub const DEFAULT_SCROLL_LINES_PER_TICK: u8 = 3;
/// Minimum allowed scroll lines per wheel tick (`1`).
pub const MIN_SCROLL_LINES_PER_TICK: u8 = 1;
/// Maximum allowed scroll lines per wheel tick (`12`).
pub const MAX_SCROLL_LINES_PER_TICK: u8 = 12;

static SAVE_TMP_NONCE: AtomicU64 = AtomicU64::new(1);

/// Configurable alert chime preset played for desktop attention events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSound {
    /// Subtle macOS Tink chime (default).
    #[default]
    Subtle,
    /// Clear macOS Glass chime.
    Glass,
    /// Crisp macOS Ping chime.
    Ping,
    /// Silent (visual notifications only).
    Off,
}

impl NotificationSound {
    /// Ordered list of all alert sound presets shown in Settings.
    pub const ALL: [Self; 4] = [Self::Subtle, Self::Glass, Self::Ping, Self::Off];

    /// Stable machine-readable identifier stored in `preferences.json`.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Subtle => "subtle",
            Self::Glass => "glass",
            Self::Ping => "ping",
            Self::Off => "off",
        }
    }

    /// Short human-readable label shown in Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Subtle => "Subtle",
            Self::Glass => "Glass",
            Self::Ping => "Ping",
            Self::Off => "Off",
        }
    }

    /// Corresponding built-in macOS system sound name, or `None` when [`Self::Off`].
    #[must_use]
    pub const fn macos_sound_name(self) -> Option<&'static str> {
        match self {
            Self::Subtle => Some("Tink"),
            Self::Glass => Some("Glass"),
            Self::Ping => Some("Ping"),
            Self::Off => None,
        }
    }

    /// Parses a sound preset case-insensitively.
    #[must_use]
    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "subtle" | "tink" | "default" => Some(Self::Subtle),
            "glass" => Some(Self::Glass),
            "ping" => Some(Self::Ping),
            "off" | "none" | "silent" => Some(Self::Off),
            _ => None,
        }
    }
}

/// Complete validated user preferences persisted in `preferences.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPreferences {
    /// Terminal font family preset or custom monospace family name.
    pub font_family: String,
    /// Terminal font size in logical pixels (`[10.0, 24.0]`, default `13.0`).
    pub font_size_px: f32,
    /// Terminal line height multiplier (`[1.0, 2.0]`, default `1.35`).
    pub line_height_multiplier: f32,
    /// Terminal character / cell width scale (`[0.85, 1.35]`, default `1.0`).
    pub cell_width_scale: f32,
    /// Scroll lines per wheel tick (`[1, 12]`, default `3`).
    pub scroll_lines_per_tick: u8,
    /// Whether scroll direction follows macOS natural scrolling (`true` by default).
    pub natural_scroll: bool,
    /// Active desktop & terminal theme preset (`Black Gold` by default).
    pub theme_id: ThemePreset,
    /// Master switch for alert sound chimes.
    pub sound_enabled: bool,
    /// Selected alert chime preset.
    pub sound_preset: NotificationSound,
    /// Master switch for desktop attention notifications.
    pub notifications_enabled: bool,
    /// Notify when an agent enters `Blocked` (`Needs You`) or `Error`.
    pub notify_on_needs_you: bool,
    /// Notify when an agent enters `Done` (task completed).
    pub notify_on_complete: bool,
    /// Allow notifications/sounds even while `wells-app` is the focused window.
    pub notify_when_focused: bool,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            font_family: DEFAULT_FONT_FAMILY.to_owned(),
            font_size_px: DEFAULT_FONT_SIZE_PX,
            line_height_multiplier: DEFAULT_LINE_HEIGHT_MULTIPLIER,
            cell_width_scale: DEFAULT_CELL_WIDTH_SCALE,
            scroll_lines_per_tick: DEFAULT_SCROLL_LINES_PER_TICK,
            natural_scroll: true,
            theme_id: ThemePreset::default(),
            sound_enabled: true,
            sound_preset: NotificationSound::Subtle,
            notifications_enabled: true,
            notify_on_needs_you: true,
            notify_on_complete: false,
            notify_when_focused: false,
        }
    }
}

/// Non-fatal load warning emitted when `preferences.json` is malformed or contains invalid values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferencesLoadWarning {
    /// Path that produced the warning.
    pub path: PathBuf,
    /// Concise banner message shown in Settings.
    pub summary: String,
    /// Detailed per-field diagnostics.
    pub details: Vec<String>,
    /// `true` when the entire file could not be parsed and full defaults were restored.
    pub fell_back_to_defaults: bool,
}

/// Result of loading `preferences.json` from disk or string.
#[derive(Debug, Clone, PartialEq)]
pub struct PreferencesLoadReport {
    /// Validated, normalized preferences safe for immediate use.
    pub preferences: AppPreferences,
    /// Optional non-fatal warning when recovery or clamping was required.
    pub warning: Option<PreferencesLoadWarning>,
}

#[derive(Debug, Serialize)]
struct PreferencesDiskFile<'a> {
    version: u32,
    preferences: &'a AppPreferences,
}

/// Clamps a line-height multiplier into `[MIN_LINE_HEIGHT_MULTIPLIER, MAX_LINE_HEIGHT_MULTIPLIER]`,
/// rounding to two decimal places and falling back to [`DEFAULT_LINE_HEIGHT_MULTIPLIER`] for
/// non-finite values.
#[must_use]
pub fn clamp_line_height_multiplier(value: f32) -> f32 {
    if !value.is_finite() {
        return DEFAULT_LINE_HEIGHT_MULTIPLIER;
    }
    let clamped = value.clamp(MIN_LINE_HEIGHT_MULTIPLIER, MAX_LINE_HEIGHT_MULTIPLIER);
    (clamped * 100.0).round() / 100.0
}

/// Clamps a character/cell width scale into `[MIN_CELL_WIDTH_SCALE, MAX_CELL_WIDTH_SCALE]`,
/// rounding to two decimal places and falling back to [`DEFAULT_CELL_WIDTH_SCALE`] for non-finite
/// values.
#[must_use]
pub fn clamp_cell_width_scale(value: f32) -> f32 {
    if !value.is_finite() {
        return DEFAULT_CELL_WIDTH_SCALE;
    }
    let clamped = value.clamp(MIN_CELL_WIDTH_SCALE, MAX_CELL_WIDTH_SCALE);
    (clamped * 100.0).round() / 100.0
}

/// Clamps scroll lines per tick into `[MIN_SCROLL_LINES_PER_TICK, MAX_SCROLL_LINES_PER_TICK]`.
#[must_use]
pub const fn clamp_scroll_lines_per_tick(value: u8) -> u8 {
    if value < MIN_SCROLL_LINES_PER_TICK {
        MIN_SCROLL_LINES_PER_TICK
    } else if value > MAX_SCROLL_LINES_PER_TICK {
        MAX_SCROLL_LINES_PER_TICK
    } else {
        value
    }
}

/// Normalizes a font family string, replacing empty/whitespace values with [`DEFAULT_FONT_FAMILY`].
#[must_use]
pub fn normalize_font_family(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY)
        || trimmed.eq_ignore_ascii_case("auto")
    {
        DEFAULT_FONT_FAMILY.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Scales and optionally reverses a vertical wheel pixel delta according to scroll preferences.
///
/// At default preferences (`scroll_lines_per_tick = 3`, `natural_scroll = true`), this is an
/// exact identity function (`adjusted == raw_dy`).
#[must_use]
pub fn adjust_scroll_delta_y(raw_dy: f32, scroll_lines_per_tick: u8, natural_scroll: bool) -> f32 {
    if !raw_dy.is_finite() {
        return 0.0;
    }
    let lines = clamp_scroll_lines_per_tick(scroll_lines_per_tick);
    if lines == DEFAULT_SCROLL_LINES_PER_TICK && natural_scroll {
        return raw_dy;
    }
    let scale = f32::from(lines) / f32::from(DEFAULT_SCROLL_LINES_PER_TICK);
    let sign = if natural_scroll { 1.0 } else { -1.0 };
    raw_dy * scale * sign
}

impl AppPreferences {
    /// Clamps and normalizes every preference field in place.
    pub fn normalize(&mut self) {
        self.font_family = normalize_font_family(&self.font_family);
        self.font_size_px = clamp_terminal_font_size(self.font_size_px);
        self.line_height_multiplier = clamp_line_height_multiplier(self.line_height_multiplier);
        self.cell_width_scale = clamp_cell_width_scale(self.cell_width_scale);
        self.scroll_lines_per_tick = clamp_scroll_lines_per_tick(self.scroll_lines_per_tick);
    }

    /// Returns a normalized copy of `self`.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.normalize();
        self
    }

    /// Resolves the optional explicit font-family override passed into `select_terminal_fonts`.
    ///
    /// When `self.font_family` is `"Auto (Nerd Font)"`, falls back to `env_override` (from
    /// `WELLS_FONT_FAMILY`); otherwise the user's explicit font selection takes precedence.
    #[must_use]
    pub fn effective_font_override<'a>(&'a self, env_override: Option<&'a str>) -> Option<&'a str> {
        let trimmed = self.font_family.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY)
            || trimmed.eq_ignore_ascii_case("auto")
        {
            env_override
                .map(str::trim)
                .filter(|value| !value.is_empty())
        } else {
            Some(trimmed)
        }
    }

    /// Loads preferences from `path` with full corrupt-config recovery.
    ///
    /// Never modifies `path` on error; falls back to safe clamped/default values and attaches
    /// a [`PreferencesLoadWarning`].
    #[must_use]
    pub fn load_from_path(path: &Path) -> PreferencesLoadReport {
        match std::fs::read_to_string(path) {
            Ok(raw) => Self::load_from_str(&raw, path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => PreferencesLoadReport {
                preferences: Self::default(),
                warning: None,
            },
            Err(err) => PreferencesLoadReport {
                preferences: Self::default(),
                warning: Some(PreferencesLoadWarning {
                    path: path.to_path_buf(),
                    summary:
                        "Could not read preferences.json; using defaults (file left untouched)."
                            .to_owned(),
                    details: vec![err.to_string()],
                    fell_back_to_defaults: true,
                }),
            },
        }
    }

    /// Parses and validates a `preferences.json` payload, recovering safely from malformed JSON,
    /// unsupported versions, wrong field types, unknown presets, and out-of-range numbers.
    #[must_use]
    pub fn load_from_str(raw: &str, path: &Path) -> PreferencesLoadReport {
        let parsed: Value = match serde_json::from_str(raw) {
            Ok(value) => value,
            Err(err) => {
                return PreferencesLoadReport {
                    preferences: Self::default(),
                    warning: Some(PreferencesLoadWarning {
                        path: path.to_path_buf(),
                        summary: "Invalid JSON in preferences.json; fell back to defaults (file left untouched)."
                            .to_owned(),
                        details: vec![err.to_string()],
                        fell_back_to_defaults: true,
                    }),
                };
            }
        };

        let Some(root) = parsed.as_object() else {
            return PreferencesLoadReport {
                preferences: Self::default(),
                warning: Some(PreferencesLoadWarning {
                    path: path.to_path_buf(),
                    summary: "preferences.json root must be a JSON object; fell back to defaults (file left untouched)."
                        .to_owned(),
                    details: vec!["expected top-level JSON object".to_owned()],
                    fell_back_to_defaults: true,
                }),
            };
        };

        if let Some(version_val) = root.get("version") {
            let valid_version = version_val
                .as_u64()
                .is_some_and(|v| v == u64::from(PREFERENCES_SCHEMA_VERSION));
            if !valid_version {
                return PreferencesLoadReport {
                    preferences: Self::default(),
                    warning: Some(PreferencesLoadWarning {
                        path: path.to_path_buf(),
                        summary: format!(
                            "Unsupported preferences.json version {version_val}; fell back to defaults (file left untouched)."
                        ),
                        details: vec![format!("expected version {PREFERENCES_SCHEMA_VERSION}")],
                        fell_back_to_defaults: true,
                    }),
                };
            }
        }

        let body = if let Some(inner) = root.get("preferences") {
            let Some(obj) = inner.as_object() else {
                return PreferencesLoadReport {
                    preferences: Self::default(),
                    warning: Some(PreferencesLoadWarning {
                        path: path.to_path_buf(),
                        summary: "preferences.json `preferences` field must be an object; fell back to defaults (file left untouched)."
                            .to_owned(),
                        details: vec!["expected `preferences` to be a JSON object".to_owned()],
                        fell_back_to_defaults: true,
                    }),
                };
            };
            obj
        } else {
            root
        };

        let mut prefs = Self::default();
        let mut details = Vec::new();
        let mut valid_fields = 0usize;

        // 1. font_family
        if let Some(val) = body.get("font_family") {
            match val.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    prefs.font_family = normalize_font_family(s);
                    valid_fields += 1;
                }
                Some(_) => {
                    details.push("font_family was empty; fell back to Auto (Nerd Font)".to_owned());
                }
                None => {
                    details.push(format!("font_family expected string, got {val}"));
                }
            }
        }

        // 2. font_size_px (or alias `font_size`)
        if let Some((key, val)) = body
            .get("font_size_px")
            .map(|v| ("font_size_px", v))
            .or_else(|| body.get("font_size").map(|v| ("font_size", v)))
        {
            match val.as_f64() {
                Some(n) if n.is_finite() => {
                    let raw_f32 = n as f32;
                    let clamped = clamp_terminal_font_size(raw_f32);
                    prefs.font_size_px = clamped;
                    valid_fields += 1;
                    if (raw_f32 - clamped).abs() > 0.001 {
                        details.push(format!(
                            "{key} ({raw_f32}) was out of range [{MIN_FONT_SIZE_PX}, {MAX_FONT_SIZE_PX}]; clamped to {clamped}"
                        ));
                    }
                }
                _ => {
                    details.push(format!("{key} expected finite number, got {val}"));
                }
            }
        }

        // 3. line_height_multiplier (or alias `line_height`)
        if let Some((key, val)) = body
            .get("line_height_multiplier")
            .map(|v| ("line_height_multiplier", v))
            .or_else(|| body.get("line_height").map(|v| ("line_height", v)))
        {
            match val.as_f64() {
                Some(n) if n.is_finite() => {
                    let raw_f32 = n as f32;
                    let clamped = clamp_line_height_multiplier(raw_f32);
                    prefs.line_height_multiplier = clamped;
                    valid_fields += 1;
                    if (raw_f32 - clamped).abs() > 0.005 {
                        details.push(format!(
                            "{key} ({raw_f32}) was out of range [{MIN_LINE_HEIGHT_MULTIPLIER}, {MAX_LINE_HEIGHT_MULTIPLIER}]; clamped to {clamped:.2}"
                        ));
                    }
                }
                _ => {
                    details.push(format!("{key} expected finite number, got {val}"));
                }
            }
        }

        // 4. cell_width_scale
        if let Some(val) = body.get("cell_width_scale") {
            match val.as_f64() {
                Some(n) if n.is_finite() => {
                    let raw_f32 = n as f32;
                    let clamped = clamp_cell_width_scale(raw_f32);
                    prefs.cell_width_scale = clamped;
                    valid_fields += 1;
                    if (raw_f32 - clamped).abs() > 0.005 {
                        details.push(format!(
                            "cell_width_scale ({raw_f32}) was out of range [{MIN_CELL_WIDTH_SCALE}, {MAX_CELL_WIDTH_SCALE}]; clamped to {clamped:.2}"
                        ));
                    }
                }
                _ => {
                    details.push(format!(
                        "cell_width_scale expected finite number, got {val}"
                    ));
                }
            }
        }

        // 5. scroll_lines_per_tick (or alias `scroll_lines`)
        if let Some((key, val)) = body
            .get("scroll_lines_per_tick")
            .map(|v| ("scroll_lines_per_tick", v))
            .or_else(|| body.get("scroll_lines").map(|v| ("scroll_lines", v)))
        {
            match val.as_i64() {
                Some(n) => {
                    let clamped = n.clamp(
                        i64::from(MIN_SCROLL_LINES_PER_TICK),
                        i64::from(MAX_SCROLL_LINES_PER_TICK),
                    ) as u8;
                    prefs.scroll_lines_per_tick = clamped;
                    valid_fields += 1;
                    if i64::from(clamped) != n {
                        details.push(format!(
                            "{key} ({n}) was out of range [{MIN_SCROLL_LINES_PER_TICK}, {MAX_SCROLL_LINES_PER_TICK}]; clamped to {clamped}"
                        ));
                    }
                }
                None => {
                    details.push(format!("{key} expected integer, got {val}"));
                }
            }
        }

        // 6. natural_scroll
        parse_bool_field(
            body,
            "natural_scroll",
            &mut prefs.natural_scroll,
            &mut valid_fields,
            &mut details,
        );

        // 7. theme_id (or alias `theme`)
        if let Some((key, val)) = body
            .get("theme_id")
            .map(|v| ("theme_id", v))
            .or_else(|| body.get("theme").map(|v| ("theme", v)))
        {
            match val.as_str().and_then(ThemePreset::from_str_lossy) {
                Some(preset) => {
                    prefs.theme_id = preset;
                    valid_fields += 1;
                }
                None => {
                    details.push(format!(
                        "unknown {key} ({val}); fell back to {}",
                        ThemePreset::default().label()
                    ));
                }
            }
        }

        // 8. sound_enabled & sound_preset
        parse_bool_field(
            body,
            "sound_enabled",
            &mut prefs.sound_enabled,
            &mut valid_fields,
            &mut details,
        );
        if let Some(val) = body.get("sound_preset") {
            match val.as_str().and_then(NotificationSound::from_str_lossy) {
                Some(preset) => {
                    prefs.sound_preset = preset;
                    valid_fields += 1;
                }
                None => {
                    details.push(format!(
                        "unknown sound_preset ({val}); fell back to {}",
                        NotificationSound::Subtle.label()
                    ));
                }
            }
        }

        // 9. Notification booleans
        parse_bool_field(
            body,
            "notifications_enabled",
            &mut prefs.notifications_enabled,
            &mut valid_fields,
            &mut details,
        );
        parse_bool_field(
            body,
            "notify_on_needs_you",
            &mut prefs.notify_on_needs_you,
            &mut valid_fields,
            &mut details,
        );
        parse_bool_field(
            body,
            "notify_on_complete",
            &mut prefs.notify_on_complete,
            &mut valid_fields,
            &mut details,
        );
        parse_bool_field(
            body,
            "notify_when_focused",
            &mut prefs.notify_when_focused,
            &mut valid_fields,
            &mut details,
        );

        prefs.normalize();

        let warning = if details.is_empty() {
            None
        } else {
            let fell_back_to_defaults = valid_fields == 0;
            let summary = if fell_back_to_defaults {
                "No valid settings in preferences.json; using defaults (file left untouched)."
                    .to_owned()
            } else {
                format!(
                    "Recovered {} invalid/out-of-range setting(s) in preferences.json (file left untouched).",
                    details.len()
                )
            };
            Some(PreferencesLoadWarning {
                path: path.to_path_buf(),
                summary,
                details,
                fell_back_to_defaults,
            })
        };

        PreferencesLoadReport {
            preferences: prefs,
            warning,
        }
    }

    /// Serializes normalized preferences to pretty JSON (`{ "version": 1, "preferences": { ... } }`).
    pub fn to_json_pretty(&self) -> Result<String> {
        let normalized = self.clone().normalized();
        let file = PreferencesDiskFile {
            version: PREFERENCES_SCHEMA_VERSION,
            preferences: &normalized,
        };
        serde_json::to_string_pretty(&file).context("serialize preferences.json")
    }

    /// Atomically persists normalized preferences to `path`, creating parent directories as needed.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create preferences directory {}", parent.display()))?;
        }
        let payload = self.to_json_pretty()?;
        let nonce = SAVE_TMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("preferences.json");
        let tmp_path =
            path.with_file_name(format!(".{file_name}.{}.{nonce}.tmp", std::process::id()));

        std::fs::write(&tmp_path, payload.as_bytes())
            .with_context(|| format!("write temporary preferences {}", tmp_path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }

        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!("atomically replace preferences file {}", path.display())
            });
        }
        Ok(())
    }
}

fn parse_bool_field(
    body: &serde_json::Map<String, Value>,
    key: &str,
    dst: &mut bool,
    valid_fields: &mut usize,
    details: &mut Vec<String>,
) {
    if let Some(val) = body.get(key) {
        match val.as_bool() {
            Some(b) => {
                *dst = b;
                *valid_fields += 1;
            }
            None => {
                details.push(format!("{key} expected boolean, got {val}"));
            }
        }
    }
}

/// Resolves the `preferences.json` path from the current process environment.
#[must_use]
pub fn resolve_preferences_path() -> Option<PathBuf> {
    resolve_preferences_path_with_env(|key| std::env::var(key).ok())
}

/// Resolves the `preferences.json` path using an injectable environment lookup.
///
/// Honors `WELLS_PREFERENCES_PATH` when set and non-empty; otherwise returns
/// `$HOME/.config/wells/preferences.json`.
#[must_use]
pub fn resolve_preferences_path_with_env(
    get_env: impl Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    if let Some(override_path) = get_env(ENV_WELLS_PREFERENCES_PATH) {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = get_env("HOME")?;
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(trimmed)
            .join(".config")
            .join("wells")
            .join("preferences.json"),
    )
}

/// Pure live-preview editing session backing Settings -> Appearance (`saved` + `draft`).
#[derive(Debug, Clone, PartialEq)]
pub struct PreferencesSession {
    saved: AppPreferences,
    draft: Option<AppPreferences>,
}

impl Default for PreferencesSession {
    fn default() -> Self {
        Self::new(AppPreferences::default())
    }
}

impl PreferencesSession {
    /// Creates a new session initialized with `saved` preferences.
    #[must_use]
    pub fn new(saved: AppPreferences) -> Self {
        Self {
            saved: saved.normalized(),
            draft: None,
        }
    }

    /// Returns the currently active preferences (`draft` when previewing, else `saved`).
    #[must_use]
    pub fn active(&self) -> &AppPreferences {
        self.draft.as_ref().unwrap_or(&self.saved)
    }

    /// Returns the last saved preferences.
    #[must_use]
    pub fn saved(&self) -> &AppPreferences {
        &self.saved
    }

    /// Returns `true` when an active live-preview draft session is open.
    #[must_use]
    pub const fn is_editing(&self) -> bool {
        self.draft.is_some()
    }

    /// Returns `true` when the active draft differs from `saved`.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft != &self.saved)
    }

    /// Opens a live-preview editing session by snapshotting `saved` into `draft`.
    pub fn begin_edit(&mut self) {
        self.draft = Some(self.saved.clone());
    }

    /// Applies an edit to the live-preview draft (starting one if not already open) and normalizes.
    pub fn update_draft(&mut self, mutate: impl FnOnce(&mut AppPreferences)) {
        let draft = self.draft.get_or_insert_with(|| self.saved.clone());
        mutate(draft);
        draft.normalize();
    }

    /// Resets the live-preview draft to factory defaults without modifying `saved` or disk.
    pub fn reset_draft_to_defaults(&mut self) {
        self.draft = Some(AppPreferences::default());
    }

    /// Discards the live-preview draft, reverting active preferences back to `saved`.
    ///
    /// Returns `true` if reverting actually changed the active preferences.
    pub fn cancel(&mut self) -> bool {
        let was_dirty = self.is_dirty();
        self.draft = None;
        was_dirty
    }

    /// Commits the normalized draft into `saved`, closes the draft, and returns the committed value.
    pub fn commit(&mut self) -> AppPreferences {
        if let Some(mut draft) = self.draft.take() {
            draft.normalize();
            self.saved = draft;
        }
        self.saved.clone()
    }

    /// Directly updates `saved` preferences (for outside-Settings shortcuts like `⌘+`/`⌘-`/`⌘0`),
    /// keeping any open draft synchronized on the mutated field.
    pub fn update_saved(&mut self, mut mutate: impl FnMut(&mut AppPreferences)) {
        mutate(&mut self.saved);
        self.saved.normalize();
        if let Some(draft) = self.draft.as_mut() {
            mutate(draft);
            draft.normalize();
        }
    }
}

/// Decision produced by [`evaluate_attention_dispatch`] for a desktop agent state transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttentionDispatchDecision {
    /// Whether to display a desktop notification banner.
    pub notify_banner: bool,
    /// Optional alert sound preset to play.
    pub play_sound: Option<NotificationSound>,
}

impl AttentionDispatchDecision {
    /// Returns `true` when neither banner nor sound should be dispatched.
    #[must_use]
    pub const fn is_silent(self) -> bool {
        !self.notify_banner && self.play_sound.is_none()
    }
}

/// Returns `true` when `WELLS_DISABLE_NOTIFICATIONS` is set to `"1"`, `"true"`, or `"yes"`.
#[must_use]
pub fn env_notifications_disabled() -> bool {
    std::env::var(ENV_WELLS_DISABLE_NOTIFICATIONS)
        .ok()
        .as_deref()
        .is_some_and(parse_env_truthy)
}

fn parse_env_truthy(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// Pure policy deciding whether an agent state transition warrants a desktop notification
/// and/or alert chime under `prefs`.
#[must_use]
pub fn evaluate_attention_dispatch(
    prefs: &AppPreferences,
    state: AgentState,
    app_is_focused: bool,
    disable_via_env: bool,
) -> AttentionDispatchDecision {
    if disable_via_env {
        return AttentionDispatchDecision {
            notify_banner: false,
            play_sound: None,
        };
    }

    let triggered = match state {
        AgentState::Blocked | AgentState::Error => prefs.notify_on_needs_you,
        AgentState::Done => prefs.notify_on_complete,
        AgentState::Working | AgentState::Idle => false,
    };

    if !triggered || (app_is_focused && !prefs.notify_when_focused) {
        return AttentionDispatchDecision {
            notify_banner: false,
            play_sound: None,
        };
    }

    let play_sound = if prefs.sound_enabled {
        prefs
            .sound_preset
            .macos_sound_name()
            .map(|_| prefs.sound_preset)
    } else {
        None
    };

    AttentionDispatchDecision {
        notify_banner: prefs.notifications_enabled,
        play_sound,
    }
}

/// Formats an AppleScript `display notification` command with optional macOS sound name.
#[must_use]
pub fn format_desktop_notification_script(
    title: &str,
    subtitle: &str,
    body: &str,
    sound: Option<NotificationSound>,
) -> String {
    let body = escape_applescript_string(body);
    let title = escape_applescript_string(title);
    let subtitle = escape_applescript_string(subtitle);
    match sound.and_then(NotificationSound::macos_sound_name) {
        Some(sound_name) => format!(
            "display notification \"{body}\" with title \"{title}\" subtitle \"{subtitle}\" sound name \"{sound_name}\""
        ),
        None => {
            format!(
                "display notification \"{body}\" with title \"{title}\" subtitle \"{subtitle}\""
            )
        }
    }
}

/// Dispatches a native macOS notification and/or alert sound asynchronously.
///
/// Always no-ops when `decision.is_silent()` or `WELLS_DISABLE_NOTIFICATIONS` is set.
pub fn dispatch_desktop_attention(
    decision: AttentionDispatchDecision,
    title: &str,
    subtitle: &str,
    body: &str,
) {
    if decision.is_silent() || env_notifications_disabled() {
        return;
    }

    if decision.notify_banner {
        let script = format_desktop_notification_script(title, subtitle, body, decision.play_sound);
        let _ = std::thread::Builder::new()
            .name("wells-app-notify".to_owned())
            .spawn(move || {
                let _ = std::process::Command::new("/usr/bin/osascript")
                    .arg("-e")
                    .arg(&script)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            });
    } else if let Some(sound_name) = decision
        .play_sound
        .and_then(NotificationSound::macos_sound_name)
    {
        let sound_path = format!("/System/Library/Sounds/{sound_name}.aiff");
        let _ = std::thread::Builder::new()
            .name("wells-app-sound".to_owned())
            .spawn(move || {
                let _ = std::process::Command::new("/usr/bin/afplay")
                    .arg(&sound_path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_test_harness::TestSandbox;

    #[test]
    fn normalization_and_clamping_handle_all_bounds_and_invalid_values() {
        let mut prefs = AppPreferences {
            font_family: "   ".to_owned(),
            font_size_px: 999.0,
            line_height_multiplier: -5.0,
            cell_width_scale: 4.2,
            scroll_lines_per_tick: 99,
            natural_scroll: false,
            theme_id: ThemePreset::Nord,
            sound_enabled: true,
            sound_preset: NotificationSound::Glass,
            notifications_enabled: true,
            notify_on_needs_you: true,
            notify_on_complete: true,
            notify_when_focused: false,
        };
        prefs.normalize();
        assert_eq!(prefs.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(prefs.font_size_px, MAX_FONT_SIZE_PX);
        assert_eq!(prefs.line_height_multiplier, MIN_LINE_HEIGHT_MULTIPLIER);
        assert_eq!(prefs.cell_width_scale, MAX_CELL_WIDTH_SCALE);
        assert_eq!(prefs.scroll_lines_per_tick, MAX_SCROLL_LINES_PER_TICK);

        let mut non_finite = AppPreferences {
            font_family: "  SF Mono  ".to_owned(),
            font_size_px: f32::NAN,
            line_height_multiplier: f32::INFINITY,
            cell_width_scale: f32::NEG_INFINITY,
            scroll_lines_per_tick: 0,
            ..AppPreferences::default()
        };
        non_finite.normalize();
        assert_eq!(non_finite.font_family, "SF Mono");
        assert_eq!(non_finite.font_size_px, DEFAULT_FONT_SIZE_PX);
        assert_eq!(
            non_finite.line_height_multiplier,
            DEFAULT_LINE_HEIGHT_MULTIPLIER
        );
        assert_eq!(non_finite.cell_width_scale, DEFAULT_CELL_WIDTH_SCALE);
        assert_eq!(non_finite.scroll_lines_per_tick, MIN_SCROLL_LINES_PER_TICK);
    }

    #[test]
    fn atomic_save_and_reload_round_trip_across_restart() {
        let sandbox = TestSandbox::new().expect("sandbox");
        let path = sandbox.root_dir().join("cfg").join("preferences.json");

        let custom = AppPreferences {
            font_family: "SF Mono".to_owned(),
            font_size_px: 16.0,
            line_height_multiplier: 1.55,
            cell_width_scale: 1.15,
            scroll_lines_per_tick: 7,
            natural_scroll: false,
            theme_id: ThemePreset::SolarizedDark,
            sound_enabled: true,
            sound_preset: NotificationSound::Ping,
            notifications_enabled: true,
            notify_on_needs_you: true,
            notify_on_complete: true,
            notify_when_focused: true,
        };
        custom.save_to_path(&path).expect("atomic save");

        let report = AppPreferences::load_from_path(&path);
        assert!(
            report.warning.is_none(),
            "unexpected warning: {:?}",
            report.warning
        );
        assert_eq!(report.preferences, custom);
    }

    #[test]
    fn corrupt_json_wrong_types_unknown_presets_and_out_of_range_recover_safely_without_overwriting()
     {
        let sandbox = TestSandbox::new().expect("sandbox");

        // 1. Completely malformed JSON
        let broken_path = sandbox.root_dir().join("broken.json");
        let broken_bytes = "{ broken json ::: never touch";
        std::fs::write(&broken_path, broken_bytes).expect("write broken");
        let broken = AppPreferences::load_from_path(&broken_path);
        assert_eq!(broken.preferences, AppPreferences::default());
        let warn = broken.warning.expect("warning for broken json");
        assert!(warn.fell_back_to_defaults);
        assert_eq!(
            std::fs::read_to_string(&broken_path).expect("read broken"),
            broken_bytes
        );

        // 2. Unsupported schema version
        let bad_ver_path = sandbox.root_dir().join("bad-ver.json");
        let bad_ver_bytes = r#"{"version": 99, "preferences": {"font_size_px": 18}}"#;
        std::fs::write(&bad_ver_path, bad_ver_bytes).expect("write bad version");
        let bad_ver = AppPreferences::load_from_path(&bad_ver_path);
        assert_eq!(bad_ver.preferences, AppPreferences::default());
        assert!(
            bad_ver
                .warning
                .expect("version warning")
                .fell_back_to_defaults
        );
        assert_eq!(
            std::fs::read_to_string(&bad_ver_path).expect("read bad version"),
            bad_ver_bytes
        );

        // 3. Partial corruption: out-of-range numbers + wrong types + unknown theme/sound
        let partial_path = sandbox.root_dir().join("partial.json");
        let partial_bytes = r#"{
            "version": 1,
            "preferences": {
                "font_family": "   ",
                "font_size_px": 999,
                "line_height_multiplier": -5,
                "cell_width_scale": "wide",
                "scroll_lines_per_tick": 50,
                "natural_scroll": false,
                "theme_id": "neon_vaporwave",
                "sound_enabled": "loud",
                "sound_preset": "airhorn",
                "notify_on_complete": true
            }
        }"#;
        std::fs::write(&partial_path, partial_bytes).expect("write partial");
        let partial = AppPreferences::load_from_path(&partial_path);
        assert_eq!(partial.preferences.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(partial.preferences.font_size_px, MAX_FONT_SIZE_PX);
        assert_eq!(
            partial.preferences.line_height_multiplier,
            MIN_LINE_HEIGHT_MULTIPLIER
        );
        assert_eq!(
            partial.preferences.cell_width_scale,
            DEFAULT_CELL_WIDTH_SCALE
        );
        assert_eq!(
            partial.preferences.scroll_lines_per_tick,
            MAX_SCROLL_LINES_PER_TICK
        );
        assert!(!partial.preferences.natural_scroll);
        assert_eq!(partial.preferences.theme_id, ThemePreset::BlackGold);
        assert!(partial.preferences.sound_enabled);
        assert_eq!(partial.preferences.sound_preset, NotificationSound::Subtle);
        assert!(partial.preferences.notify_on_complete);

        let partial_warn = partial.warning.expect("partial recovery warning");
        assert!(!partial_warn.fell_back_to_defaults);
        assert!(partial_warn.details.len() >= 6);
        assert_eq!(
            std::fs::read_to_string(&partial_path).expect("partial untouched"),
            partial_bytes
        );
    }

    #[test]
    fn new_and_missing_themes_use_black_gold_without_overriding_saved_choices() {
        let load = |json: &str| {
            AppPreferences::load_from_str(json, Path::new("preferences.json"))
                .preferences
                .theme_id
        };
        assert_eq!(AppPreferences::default().theme_id, ThemePreset::BlackGold);
        assert_eq!(load(r#"{"font_size_px": 16}"#), ThemePreset::BlackGold);
        assert_eq!(load(r#"{"theme": "default"}"#), ThemePreset::BlackGold);
        assert_eq!(load(r#"{"theme": "dark"}"#), ThemePreset::Midnight);
        for preset in ThemePreset::ALL {
            let json = serde_json::json!({"preferences":{"theme_id":preset.id()}});
            assert_eq!(load(&json.to_string()), preset);
        }
    }

    #[test]
    fn live_preview_session_edit_cancel_reset_and_commit_state_machine() {
        let initial = AppPreferences::default();
        let mut session = PreferencesSession::new(initial.clone());
        assert!(!session.is_editing());
        assert!(!session.is_dirty());

        // Begin edit -> preview reflects draft without changing saved.
        session.begin_edit();
        assert!(session.is_editing());
        assert!(!session.is_dirty());
        session.update_draft(|p| {
            p.theme_id = ThemePreset::PaperLight;
            p.font_size_px = 18.0;
            p.line_height_multiplier = 1.6;
        });
        assert!(session.is_dirty());
        assert_eq!(session.active().theme_id, ThemePreset::PaperLight);
        assert_eq!(session.active().font_size_px, 18.0);
        assert_eq!(session.saved().theme_id, ThemePreset::BlackGold);

        // Cancel reverts cleanly back to saved.
        assert!(session.cancel());
        assert!(!session.is_editing());
        assert!(!session.is_dirty());
        assert_eq!(session.active(), &initial);

        // Edit again -> apply commits to saved.
        session.begin_edit();
        session.update_draft(|p| {
            p.theme_id = ThemePreset::Nord;
            p.cell_width_scale = 1.2;
        });
        let committed = session.commit();
        assert_eq!(committed.theme_id, ThemePreset::Nord);
        assert_eq!(committed.cell_width_scale, 1.2);
        assert_eq!(session.saved(), &committed);
        assert!(!session.is_editing());

        // Reset defaults previews defaults without touching saved until commit.
        session.begin_edit();
        session.reset_draft_to_defaults();
        assert!(session.is_dirty());
        assert_eq!(session.active().theme_id, ThemePreset::BlackGold);
        assert_eq!(session.saved().theme_id, ThemePreset::Nord);
        assert!(session.cancel());
        assert_eq!(session.active().theme_id, ThemePreset::Nord);
    }

    #[test]
    fn scroll_delta_adjustment_and_font_override_resolution() {
        // Default scroll is exact identity.
        assert_eq!(adjust_scroll_delta_y(17.0, 3, true), 17.0);
        assert_eq!(adjust_scroll_delta_y(-17.0, 3, true), -17.0);
        // Doubled sensitivity scales delta by 2x.
        assert_eq!(adjust_scroll_delta_y(10.0, 6, true), 20.0);
        // Reversed natural scroll flips sign.
        assert_eq!(adjust_scroll_delta_y(10.0, 3, false), -10.0);
        // Non-finite delta returns 0.
        assert_eq!(adjust_scroll_delta_y(f32::NAN, 6, true), 0.0);

        let default_prefs = AppPreferences::default();
        assert_eq!(
            default_prefs.effective_font_override(Some("Menlo")),
            Some("Menlo")
        );
        assert_eq!(default_prefs.effective_font_override(Some("  ")), None);

        let explicit = AppPreferences {
            font_family: "SF Mono".to_owned(),
            ..AppPreferences::default()
        };
        assert_eq!(
            explicit.effective_font_override(Some("Menlo")),
            Some("SF Mono")
        );
    }

    #[test]
    fn attention_dispatch_policy_respects_all_preferences_and_env_disable() {
        let mut prefs = AppPreferences::default();

        // Env kill-switch suppresses everything.
        let env_off = evaluate_attention_dispatch(&prefs, AgentState::Blocked, false, true);
        assert!(env_off.is_silent());

        // Unfocused + Blocked -> banner + Subtle sound.
        let blocked = evaluate_attention_dispatch(&prefs, AgentState::Blocked, false, false);
        assert!(blocked.notify_banner);
        assert_eq!(blocked.play_sound, Some(NotificationSound::Subtle));

        // Focused + notify_when_focused=false -> silent.
        let focused = evaluate_attention_dispatch(&prefs, AgentState::Blocked, true, false);
        assert!(focused.is_silent());

        // Enable notify_when_focused + notify_on_complete + Glass sound.
        prefs.notify_when_focused = true;
        prefs.notify_on_complete = true;
        prefs.sound_preset = NotificationSound::Glass;
        let done = evaluate_attention_dispatch(&prefs, AgentState::Done, true, false);
        assert!(done.notify_banner);
        assert_eq!(done.play_sound, Some(NotificationSound::Glass));

        // Sound Off -> banner only, no sound.
        prefs.sound_preset = NotificationSound::Off;
        let silent_sound = evaluate_attention_dispatch(&prefs, AgentState::Error, false, false);
        assert!(silent_sound.notify_banner);
        assert_eq!(silent_sound.play_sound, None);

        // Notifications disabled, sound enabled -> chime only.
        prefs.notifications_enabled = false;
        prefs.sound_preset = NotificationSound::Ping;
        let chime_only = evaluate_attention_dispatch(&prefs, AgentState::Blocked, false, false);
        assert!(!chime_only.notify_banner);
        assert_eq!(chime_only.play_sound, Some(NotificationSound::Ping));

        // AppleScript formatting escapes quotes and includes sound name when set.
        let script = format_desktop_notification_script(
            "wells: \"worker\"",
            "blocked",
            "needs input",
            Some(NotificationSound::Glass),
        );
        assert!(script.contains("sound name \"Glass\""));
        assert!(script.contains("\\\"worker\\\""));
    }

    #[test]
    fn resolve_preferences_path_honors_env_override_then_home_config() {
        let env_path = resolve_preferences_path_with_env(|k| match k {
            ENV_WELLS_PREFERENCES_PATH => Some("/tmp/custom-prefs.json".to_owned()),
            "HOME" => Some("/Users/tester".to_owned()),
            _ => None,
        });
        assert_eq!(env_path, Some(PathBuf::from("/tmp/custom-prefs.json")));

        let home_path = resolve_preferences_path_with_env(|k| match k {
            "HOME" => Some("/Users/tester".to_owned()),
            _ => None,
        });
        assert_eq!(
            home_path,
            Some(PathBuf::from(
                "/Users/tester/.config/wells/preferences.json"
            ))
        );
    }
}

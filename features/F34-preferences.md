# F34 — 設定與外觀

- **Status**: `done`
- **Dependencies**: F33

## Definition of Done

- [x] 調整字型、行高、字寬、滾輪、縮放、主題、音效與通知
- [x] 即時預覽、取消及重啟保留，損壞設定能回復
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Implementation Summary

- **Theme system (`crates/wells-app/src/theme.rs`)**:
  - Added `ThemePreset` (`Midnight`, `Nord`, `SolarizedDark`, `PaperLight`) and `ThemePalette` semantic tokens (`bg_canvas`, `bg_surface`, `bg_elevated`, `bg_hover`, `bg_active`, `bg_input`, `border`, `border_subtle`, `text_primary`, `text_secondary`, `text_muted`, `accent`, `terminal_bg`, `terminal_fg`, cursor/selection/search colors, and 16-color ANSI palette).
  - Preserved exact default hex values for `ThemePreset::Midnight` so default rendering stays pixel-identical to existing visual baselines, and added WCAG 2.1 contrast verification plus live terminal/scrollback line remapping (`remap_rendered_line`).
- **Validated preferences, live preview & corrupt-config recovery (`crates/wells-app/src/preferences.rs`, `terminal.rs`, `ui.rs`, `ui/team_workspace.rs`)**:
  - Added `AppPreferences` persisted atomically to `~/.config/wells/preferences.json` (overridable via `WELLS_PREFERENCES_PATH`) with full clamping & normalization for `font_family`, `font_size_px` (`[10.0, 24.0]`), `line_height_multiplier` (`[1.0, 2.0]`), `cell_width_scale` (`[0.85, 1.35]`), `scroll_lines_per_tick` (`[1, 12]`), `natural_scroll`, `theme_id`, `sound_enabled`, `sound_preset` (`Subtle`, `Glass`, `Ping`, `Off`), and desktop notification triggers (`notifications_enabled`, `notify_on_needs_you`, `notify_on_complete`, `notify_when_focused`).
  - Wired `terminal_metrics_for_preferences` into live cell-grid measurement and PTY resize (`TIOCSWINSZ`), synchronized `⌘+`/`⌘-`/`⌘0` zoom with both `preferences.json` and legacy `layout.json`, wired scroll sensitivity/direction into `handle_terminal_scroll`, and wired attention notification/sound dispatch (respecting `WELLS_DISABLE_NOTIFICATIONS=1`) into daemon status transitions.
  - Added `Appearance` tab in Settings (`settings-tab-appearance`) backed by `PreferencesSession`: live preview updates immediately, **Cancel** (`settings-prefs-cancel`) / `Esc` reverts cleanly without writing to disk, **Reset Defaults** (`settings-prefs-reset`) previews factory defaults, and **Save** (`settings-prefs-save`) persists atomically.
  - Corrupt/invalid `preferences.json` falls back safely to clamped/default values, surfaces a non-fatal warning banner (`settings-prefs-warning`), and preserves the broken file untouched on disk until explicit Save.

## Verification Results

- Reviewed `ADR-0014`, `ADR-0015`, `ADR-0018`, and `ADR-0019` prior to implementation.
- `cargo fmt --all -- --check`: passed.
- `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`: passed (0 warnings).
- `RUSTFLAGS="-D warnings" cargo clippy -p wells-app --features gui-visual --all-targets -- -D warnings`: passed (0 warnings).
- `./scripts/gui-visual.sh headless`: **16/16** `gui_regression` tests + `workspace_modal_uses_gpui_keyboard_dispatch_and_restores_terminal_surface` passed (including `gui_regression_f34_preferences_live_preview_cancel_save_and_restart_reload` and `gui_regression_f34_corrupt_preferences_recovers_warns_and_preserves_file_until_save` verifying non-overlapping layout at `1280x820` and `720x520`).
- `./scripts/verify.sh`: all 6 gates passed — **441** workspace unit tests (`141` in `wells-app`, including `7` preferences unit tests, `4` theme unit tests, `1` terminal metrics test, `2` F34 GUI regression tests) and **99** workspace integration tests (`18` in `wells-app/tests/app_daemon_sync.rs`, including `f34_preferences_persistence_corrupt_recovery_and_live_pty_typography_resize` verifying `WELLS_PREFERENCES_PATH` round-trip, corrupt recovery, and live PTY `TIOCSWINSZ` resize in `TestSandbox`), with zero `/tmp/w-*` leaks.

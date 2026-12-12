# GPUI GUI regression checks

`scripts/gui-visual.sh headless` runs the deterministic GPUI event-dispatch check. It creates a real `WellsAppView` on GPUI's test platform, dispatches mouse and keyboard events, and verifies palette dismissal, the terminal surface, and text-focus restoration. The normal `cargo test --workspace --lib --bins` CI job includes this check. It does not provide native compositor evidence.

On macOS, run `scripts/gui-visual.sh native` for the opt-in native Metal rendering runner. It starts a dedicated GPUI application on AppKit's main thread, renders an isolated disconnected Wells workspace, and compares pixels with `crates/wells-app/tests/gui-baselines/workspace-empty.png`; mismatches write `/tmp/wells-f26-visual-diff.png` and report the changed-pixel count. Native rendering is intentionally separate from ordinary headless CI.

To intentionally refresh the native baseline after reviewing the UI change and capture environment, run `scripts/gui-visual.sh update`. The script writes the PNG baseline used by the native comparison test.

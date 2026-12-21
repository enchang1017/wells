#!/usr/bin/env bash
set -euo pipefail

mode="${1:-headless}"
case "$mode" in
  headless)
    cargo test -p wells-app --lib gui_regression
    cargo test -p wells-app --lib workspace_modal_uses_gpui_keyboard_dispatch_and_restores_terminal_surface
    ;;
  e2e)
    out_dir="${2:-/tmp/wells-gui-e2e}"
    WELLS_DISABLE_NOTIFICATIONS=1 cargo run -p wells-app --features gui-visual --bin wells-gui-visual -- e2e --out-dir "$out_dir"
    ;;
  git)
    out_dir="${2:-/tmp/wells-git-visual}"
    WELLS_DISABLE_NOTIFICATIONS=1 cargo run -p wells-app --features gui-visual --bin wells-git-visual -- --out-dir "$out_dir"
    ;;
  radar)
    out_dir="${2:-/tmp/wells-radar-visual}"
    WELLS_DISABLE_NOTIFICATIONS=1 cargo run -p wells-app --features gui-visual --bin wells-radar-visual -- --out-dir "$out_dir"
    ;;
  settings)
    out_dir="${2:-/tmp/wells-settings-visual}"
    WELLS_DISABLE_NOTIFICATIONS=1 cargo run -p wells-app --features gui-visual --bin wells-settings-visual -- --out-dir "$out_dir"
    ;;
  native)
    WELLS_BIN=/usr/bin/false SHELL=/bin/false WELLS_DISABLE_NOTIFICATIONS=1 cargo run -p wells-app --features gui-visual --bin wells-gui-visual -- compare
    ;;
  update)
    WELLS_BIN=/usr/bin/false SHELL=/bin/false WELLS_DISABLE_NOTIFICATIONS=1 cargo run -p wells-app --features gui-visual --bin wells-gui-visual -- update
    ;;
  *)
    echo "usage: $0 [headless|e2e [out-dir]|git [out-dir]|radar [out-dir]|settings [out-dir]|native|update]" >&2
    exit 2
    ;;
esac

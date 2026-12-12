#!/usr/bin/env bash
set -euo pipefail

mode="${1:-headless}"
case "$mode" in
  headless)
    cargo test -p wells-app --lib workspace_modal_uses_gpui_keyboard_dispatch_and_restores_terminal_surface
    ;;
  native)
    WELLS_BIN=/usr/bin/false SHELL=/bin/false WELLS_DISABLE_NOTIFICATIONS=1 cargo run -p wells-app --features gui-visual --bin wells-gui-visual -- compare
    ;;
  update)
    WELLS_BIN=/usr/bin/false SHELL=/bin/false WELLS_DISABLE_NOTIFICATIONS=1 cargo run -p wells-app --features gui-visual --bin wells-gui-visual -- update
    ;;
  *)
    echo "usage: $0 [headless|native|update]" >&2
    exit 2
    ;;
esac

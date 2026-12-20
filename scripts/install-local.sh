#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_DIR="${WELLS_APP_DIR:-/Applications}"
PULL=1
OPEN_APP=1
ASSUME_YES=0

usage() {
  cat <<'USAGE'
Usage: scripts/install-local.sh [--no-pull] [--no-open] [--yes]

Builds this checkout and installs it as the current local Wells:
  1. git pull --ff-only (skip with --no-pull)
  2. cargo install the `wells` CLI
  3. bundle Wells.app and install it with `wells update apply --rebuild`, which keeps
     the previous app for `wells update rollback` (quits a running Wells first)
  4. restart the daemon when it is a different build (asks first if sessions are running)
  5. reopen Wells.app (skip with --no-open)

  --yes   restart a stale daemon without asking, even if sessions are running

Environment: WELLS_APP_DIR (default /Applications), CARGO_INSTALL_ROOT.
USAGE
}

for arg in "$@"; do
  case "$arg" in
    --no-pull) PULL=0 ;;
    --no-open) OPEN_APP=0 ;;
    --yes|-y) ASSUME_YES=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $arg" >&2; usage >&2; exit 1 ;;
  esac
done

step() { printf '\n==> %s\n' "$*"; }
fail() { echo "install-local: $*" >&2; exit 1; }

[[ "$(uname -s)" == Darwin ]] || fail "must run on macOS"
command -v cargo >/dev/null 2>&1 || fail "cargo not found"
cd "$ROOT_DIR"

if [[ "$PULL" -eq 1 ]]; then
  step "Pulling latest changes"
  git pull --ff-only
fi

step "Installing the wells CLI"
cargo install --locked --path crates/wells-cli
INSTALL_ROOT="${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}"
CLI_BIN="$INSTALL_ROOT/bin/wells"
[[ -x "$CLI_BIN" ]] || fail "expected the CLI at $CLI_BIN"
NEW_VERSION="$("$CLI_BIN" --version | awk '{print $2}')"

step "Bundling Wells.app"
./scripts/bundle-macos-app.sh
BUNDLE="${CARGO_TARGET_DIR:-$ROOT_DIR/target}/release/Wells.app"
[[ -d "$BUNDLE" ]] || fail "bundle not found at $BUNDLE"

if pgrep -f "/Wells.app/Contents/MacOS/wells-app" >/dev/null 2>&1; then
  step "Quitting the running Wells.app"
  osascript -e 'tell application id "dev.wells.app" to quit' >/dev/null 2>&1 || true
  for _ in $(seq 1 50); do
    pgrep -f "/Wells.app/Contents/MacOS/wells-app" >/dev/null 2>&1 || break
    sleep 0.2
  done
  pkill -f "/Wells.app/Contents/MacOS/wells-app" >/dev/null 2>&1 || true
fi

step "Signing the local bundle (ad hoc)"
codesign --force --sign - "$BUNDLE/Contents/MacOS/wells"
codesign --force --sign - "$BUNDLE/Contents/MacOS/wells-app"
codesign --force --sign - "$BUNDLE"

step "Installing $APP_DIR/Wells.app"
mkdir -p "$APP_DIR"
if [[ -d "$APP_DIR/Wells.app" ]]; then
  WELLS_APP_DIR="$APP_DIR" "$CLI_BIN" update apply --package "$BUNDLE" --rebuild \
    || fail "wells update apply refused the build; the installed app was not changed"
else
  ditto "$BUNDLE" "$APP_DIR/Wells.app"
fi

restart_daemon_if_stale() {
  local status running_version running_sessions
  if ! status="$("$CLI_BIN" server status --json --no-autostart 2>/dev/null)"; then
    echo "No daemon running; Wells starts the new one on launch."
    return
  fi
  running_version="$(printf '%s' "$status" | sed -n 's/.*"binary_version": *"\([^"]*\)".*/\1/p')"
  running_sessions="$(printf '%s' "$status" | sed -n 's/.*"running_session_count": *\([0-9]*\).*/\1/p')"
  if [[ "$running_version" == "$NEW_VERSION" ]]; then
    echo "Daemon already runs $NEW_VERSION."
    return
  fi
  echo "Daemon runs ${running_version:-unknown}; this build is $NEW_VERSION."
  if [[ "${running_sessions:-0}" -gt 0 && "$ASSUME_YES" -eq 0 ]]; then
    local answer=""
    if [[ -t 0 ]]; then
      read -r -p "Restarting stops ${running_sessions} running session(s). Restart now? [y/N] " answer
    fi
    if [[ ! "$answer" =~ ^[Yy]$ ]]; then
      echo "Kept the old daemon. Wells will warn until you run: wells server stop --force"
      return
    fi
  fi
  "$CLI_BIN" server stop --force
}

step "Checking the daemon"
restart_daemon_if_stale

FIRST_ON_PATH="$(command -v wells || true)"
if [[ -n "$FIRST_ON_PATH" && "$FIRST_ON_PATH" != "$CLI_BIN" ]]; then
  FIRST_VERSION="$("$FIRST_ON_PATH" --version 2>/dev/null | awk '{print $2}' || true)"
  if [[ "$FIRST_VERSION" != "$NEW_VERSION" ]]; then
    printf '\nwarning: `wells` on PATH is %s (%s), not the new %s.\n' \
      "$FIRST_ON_PATH" "${FIRST_VERSION:-unknown}" "$CLI_BIN" >&2
    echo "Remove the old copy or put $(dirname "$CLI_BIN") first on PATH." >&2
  fi
fi

if [[ "$OPEN_APP" -eq 1 ]]; then
  step "Opening Wells"
  open "$APP_DIR/Wells.app"
fi

printf '\nInstalled wells %s\n' "$NEW_VERSION"

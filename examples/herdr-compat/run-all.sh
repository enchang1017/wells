#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
WELLS="${WELLS:-wells}"
sandbox=$(mktemp -d /tmp/wcompat.XXXXXX)
chmod 700 "$sandbox"
mkdir -p "$sandbox/st" "$sandbox/lg" "$sandbox/home"

export WELLS
export WELLS_SOCKET="$sandbox/d.sock"
export WELLS_STATE_DIR="$sandbox/st"
export WELLS_LOG_DIR="$sandbox/lg"
export WELLS_DISABLE_NOTIFICATIONS=1
export HOME="$sandbox/home"

cleanup() {
  "$WELLS" kill --all --force >/dev/null 2>&1 || true
  "$WELLS" server stop >/dev/null 2>&1 || true
  rm -rf "$sandbox"
}
trap cleanup EXIT INT TERM

"$WELLS" server start >/dev/null

status=0
for script in "$here"/[0-9][0-9]-*.sh; do
  echo "== $(basename "$script")"
  if ! sh "$script"; then
    echo "FAILED $(basename "$script")"
    status=1
  fi
done
exit "$status"

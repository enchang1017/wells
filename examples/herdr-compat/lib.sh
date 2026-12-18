#!/bin/sh
set -eu

: "${WELLS_SOCKET:?WELLS_SOCKET must point at an isolated daemon socket (use run-all.sh)}"
: "${WELLS_STATE_DIR:?WELLS_STATE_DIR must point at an isolated state directory (use run-all.sh)}"
if [ "$WELLS_SOCKET" = "/tmp/wells-$(id -u)/daemon.sock" ]; then
  echo "refusing to run against the default daemon socket $WELLS_SOCKET" >&2
  exit 64
fi

WELLS="${WELLS:-wells}"
COMPAT_TMP="${COMPAT_TMP:-$WELLS_STATE_DIR/herdr-compat}"
mkdir -p "$COMPAT_TMP"

w() { "$WELLS" "$@"; }

ok() { printf 'ok %s\n' "$1"; }

unsupported() { printf 'unsupported %s -> %s\n' "$1" "$2"; }

fail() {
  printf 'FAIL %s\n' "$1" >&2
  exit 1
}

expect_contains() {
  case "$1" in
    *"$2"*) ;;
    *) fail "$3: expected '$2' in: $1" ;;
  esac
}

expect_not_contains() {
  case "$1" in
    *"$2"*) fail "$3: did not expect '$2' in: $1" ;;
    *) ;;
  esac
}

run_rc() {
  set +e
  "$@" >"$COMPAT_TMP/last.out" 2>"$COMPAT_TMP/last.err"
  LAST_RC=$?
  set -e
}

expect_rc() {
  want=$1
  label=$2
  shift 2
  run_rc "$@"
  [ "$LAST_RC" -eq "$want" ] || fail "$label: expected exit $want, got $LAST_RC ($(cat "$COMPAT_TMP/last.err"))"
}

json_field() {
  sed -n "s/.*\"$1\": \"\\([^\"]*\\)\".*/\\1/p" | head -n 1
}

wait_for_screen() {
  run_rc w supervise "$1" --match "$2" --timeout-ms "${3:-5000}"
  [ "$LAST_RC" -eq 3 ] || fail "screen of $1 never showed '$2' (supervise exit $LAST_RC)"
}

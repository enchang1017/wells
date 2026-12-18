#!/bin/sh
. "$(dirname "$0")/lib.sh"

run_rc w desktop windows --json
case "$LAST_RC" in
  0)
    expect_contains "$(cat "$COMPAT_TMP/last.out")" "windows" "desktop windows"
    w desktop state --json >/dev/null
    w desktop actions --available --json >/dev/null
    ok "herdr-app status / commands -> wells desktop state / wells desktop actions"
    ;;
  3)
    expect_contains "$(cat "$COMPAT_TMP/last.out")" "not running" "desktop windows without app"
    ok "herdr-app without a running app -> wells desktop exits 3 (Wells.app is not running)"
    ;;
  *) fail "wells desktop windows: unexpected exit $LAST_RC" ;;
esac

run_rc w desktop diagnose
expect_contains "$(cat "$COMPAT_TMP/last.out")" "daemon socket" "desktop diagnose"
ok "diagnose the app -> wells desktop diagnose (lists daemon and desktop sockets even without the app)"

unsupported "herdr-app do terminal.keep --terminal <t> --place right" "no CLI action mounts an existing session into a new pane"
unsupported "herdr-app do layout.resize --id <pane> --weight N" "wells desktop run pane.grow_split | pane.shrink_split | pane.equalize_splits on the focused pane"
unsupported "hc run --label herdr.space=<id> --label herdr.tab=<id>" "labels do not place sessions; open them with wells desktop run tab.new / session.new"
unsupported "pane mods (--mod change-radar)" "not implemented"

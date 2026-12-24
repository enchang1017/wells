#!/bin/sh
. "$(dirname "$0")/lib.sh"

lead=$(w run --bg --name kids-lead --json -- /bin/sh -c 'while IFS= read -r l; do echo "GOT:$l"; done' | json_field address)
[ -n "$lead" ] || fail "lead session did not start"

w run --bg --name kids-ok --parent "$lead" -e WELLS="$WELLS" -- /bin/sh -c 'w_parent="$WELLS_PARENT_SESSION_ID"; "$WELLS" send "$w_parent" "report from kids-ok" >/dev/null; sleep 0.3; exit 0' >/dev/null
w run --bg --name kids-bad --parent kids-lead -- /bin/sh -c 'sleep 0.6; exit 4' >/dev/null
expect_contains "$(w ls --json)" '"parent_session_id"' "hc run --parent"
ok "hc run --bg --parent <t> -> wells run --bg --parent <t> (name, address or ID)"

wait_for_screen "$lead" "report from kids-ok</wells>"
ok "hc send \$HC_TERMINAL_ID -> wells send \"\$WELLS_PARENT_SESSION_ID\" <text>"

expect_rc 1 "hc wait --children all" w supervise --parent "$lead" --timeout-ms 10000
expect_contains "$(cat "$COMPAT_TMP/last.out")" "exit=4" "hc wait --children all"
ok "hc wait --children all -> wells supervise --parent <t> (exit 1 when a child failed)"

wait_for_screen "$lead" "kids-bad\" event=\"exited\">code=4"
ok "hc parent notes -> wells parent-notify <t> --on (draft-safe, default on)"

w run --bg --name kids-fast --parent "$lead" -- /bin/sh -c 'exit 0' >/dev/null
w run --bg --name kids-slow --parent "$lead" -- /bin/sh -c 'sleep 30' >/dev/null
expect_rc 0 "hc wait --children any" w supervise kids-fast kids-slow --any --timeout-ms 10000
ok "hc wait --children any -> wells supervise <t>... --any"

w run --bg --name kids-server -- /bin/sh -c 'sleep 0.2; echo "listening on 8080"; sleep 30' >/dev/null
expect_rc 3 "hc wait --output" w supervise kids-server --match "listening on" --timeout-ms 10000
ok "hc wait <t> --output X -> wells supervise <t> --match X (exit 3)"

w kill kids-lead >/dev/null
expect_contains "$(w ls --running)" "kids-slow" "children outlive parent"
ok "hc run --outlive-parent -> default: wells never ends children with their parent"

w kill kids-server >/dev/null
expect_rc 0 "hc wait <t>" w wait kids-server --timeout 5
expect_rc 124 "hc wait timeout" w wait kids-slow --state done --timeout 0.2
ok "hc wait <t> -> wells wait <t> [--state ...] [--timeout S] (exit 124 on timeout)"

for t in kids-lead kids-ok kids-bad kids-fast kids-slow kids-server; do
  w rm --force "$t" >/dev/null
done
ok "cleanup children -> wells rm --force <t>"

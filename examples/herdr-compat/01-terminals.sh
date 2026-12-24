#!/bin/sh
. "$(dirname "$0")/lib.sh"

out=$(w run -- /bin/sh -c 'echo fg-output; exit 3' </dev/null) && rc=0 || rc=$?
expect_contains "$out" "fg-output" "hc run <cmd>"
[ "$rc" -eq 3 ] || fail "hc run <cmd>: expected exit 3, got $rc"
ok "hc run <cmd> -> wells run -- <cmd> (streams output, returns exit code)"

addr=$(w run --bg --name term-echo --json -- /bin/sh -c 'echo READY; while IFS= read -r l; do echo "GOT:$l"; done' | json_field address)
[ -n "$addr" ] || fail "hc run --bg: no short address returned"
ok "hc run --bg --name -> wells run --bg --name --json (address $addr)"

"$WELLS" events --json --target term-echo >"$COMPAT_TMP/events.ndjson" 2>/dev/null </dev/null &
events_pid=$!

expect_contains "$(w ls --running)" "term-echo" "hc ls"
ok "hc ls -> wells ls --running"

w label "$addr" set role=demo >/dev/null
expect_contains "$(w ls -l role=demo --json)" "\"address\": \"$addr\"" "hc label"
ok "hc label <t> k=v -> wells label <t> set k=v (filter: wells ls -l k=v)"
expect_contains "$(w get "$addr" --json)" "\"name\": \"term-echo\"" "hc get"
ok "hc get <t> -> wells get <t> --json"

wait_for_screen "$addr" READY
w send "$addr" "hello wells" >/dev/null
wait_for_screen "$addr" "GOT:hello wells"
expect_contains "$(w read "$addr" -n 5)" "GOT:hello wells" "hc read"
ok "hc send <t> <text> -> wells send <t> <text>"
ok "hc read <t> --lines N -> wells read <t> -n N"

w send "$addr" --keys ctrl-c >/dev/null
expect_rc 0 "hc keys" w wait "$addr" --state exited --timeout 5
ok "hc keys <t> ctrl+c -> wells send <t> --keys ctrl-c"

kill "$events_pid" 2>/dev/null || true
wait "$events_pid" 2>/dev/null || true
expect_contains "$(cat "$COMPAT_TMP/events.ndjson")" "session_exited" "hc events"
ok "hc events -> wells events --json"

expect_contains "$(w ls)" "term-echo" "hc ls --all"
ok "hc ls --all -> wells ls (exited sessions are listed until removed)"

w rm "$addr" >/dev/null
expect_not_contains "$(w ls)" "term-echo" "hc rm"
ok "hc rm <t> -> wells rm <t>"

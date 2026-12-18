#!/bin/sh
. "$(dirname "$0")/lib.sh"

out=$(w exec --cwd "$COMPAT_TMP" -- /bin/sh -c 'echo exec-out; echo exec-err >&2; exit 3' 2>"$COMPAT_TMP/exec.err") && rc=0 || rc=$?
[ "$rc" -eq 3 ] || fail "hc exec: expected exit 3, got $rc"
expect_contains "$out" "exec-out" "hc exec stdout"
expect_contains "$(cat "$COMPAT_TMP/exec.err")" "exec-err" "hc exec stderr"
ok "hc exec <cmd> -> wells exec -- <cmd> (exact stdout, stderr and exit code)"

target="$COMPAT_TMP/files/notes.txt"
w file write "$target" --content "alpha beta" --create-parents >/dev/null
expect_contains "$(w file read "$target")" "alpha beta" "hc file read"
ok "hc file write|read -> wells file write|read"

w file replace "$target" --old beta --new gamma >/dev/null
expect_contains "$(w file read "$target")" "alpha gamma" "hc file edit"
expect_rc 3 "hc file edit missing text" w file replace "$target" --old missing --new x
ok "hc file edit --old --new -> wells file replace --old --new (exit 3 target_not_found when the text is absent)"

expect_contains "$(w machine ls)" "No remote machines" "hc machine ls"
ok "hc machine ls -> wells machine ls"

schema=$(w schema --compact)
for method in session.spawn session.supervise layout.get layout.update layout.watch; do
  expect_contains "$schema" "\"name\":\"$method\"" "hc schema"
done
ok "hc schema -> wells schema (OpenRPC, includes layout.get/update/watch)"

expect_contains "$(w server status)" "running" "hc server status"
ok "hc server status -> wells server status"

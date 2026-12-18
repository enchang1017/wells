#!/bin/sh
. "$(dirname "$0")/lib.sh"

agent=$(w run --bg --name attn-agent --json -- /bin/sh -c 'while IFS= read -r l; do echo "GOT:$l"; done' | json_field address)
[ -n "$agent" ] || fail "agent session did not start"

w report --target "$agent" --state working --message "running tests" >/dev/null
w report --target "$agent" --state needs_you --message "approve deploy?" --choice y --choice n >/dev/null
ok "OSC 7501 blocked status -> wells report --state needs_you (or the agent's OSC 7501 hook)"

attention=$(w attention --json)
expect_contains "$attention" "approve deploy?" "needs-you inbox"
expect_contains "$attention" "attn-agent" "needs-you inbox"
ok "blocked terminals list -> wells attention --json"

expect_rc 1 "send to blocked" w deliver "$agent" "auto-confirm" --timeout-ms 0
expect_contains "$(cat "$COMPAT_TMP/last.out" "$COMPAT_TMP/last.err")" "blocked" "send to blocked"
ok "hc send refuses blocked -> wells deliver refuses blocked (--allow-while-blocked to override)"

w reply "$agent" y >/dev/null
wait_for_screen "$agent" "GOT:y"
expect_contains "$(w attention --json)" "[]" "reply clears attention"
ok "answer a blocked agent -> wells reply <t> <text> (state back to working)"

w deliver "$agent" "queued note" --quiet-ms 50 --idempotency-key note-1 >/dev/null
wait_for_screen "$agent" "GOT:queued note"
ok "hc send (draft-safe) -> wells deliver <t> <text> [--idempotency-key K]"

w report --target "$agent" --state done --message "finished" >/dev/null
expect_rc 0 "wait done" w wait "$agent" --state done --timeout 5
ok "status done -> wells report --state done; wells wait <t> --state done"

unsupported "herdr-app inbox toast (~/.config/herdr-app/inbox/*.json)" "daemon posts macOS notifications when a session turns needs_you or error (done with WELLS_NOTIFY_ON_DONE=1)"

w rm --force "$agent" >/dev/null

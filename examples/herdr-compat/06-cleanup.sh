#!/bin/sh
. "$(dirname "$0")/lib.sh"

w run --bg --name clean-a -- /bin/sh -c 'sleep 30' >/dev/null
w run --bg --name clean-b -- /bin/sh -c 'sleep 30' >/dev/null

w kill clean-a >/dev/null
expect_rc 0 "kill then wait" w wait clean-a --state exited --timeout 5
w rm clean-a >/dev/null
ok "hc kill <t>; hc rm <t> -> wells kill <t>; wells rm <t>"

expect_rc 1 "rm running" w rm clean-b
w rm --force clean-b >/dev/null
expect_not_contains "$(w ls)" "clean-b" "rm --force"
ok "kill and remove in one step -> wells rm --force <t> (plain rm refuses a running session)"

w run --bg --name clean-c -- /bin/sh -c 'sleep 30' >/dev/null
w run --bg --name clean-d -- /bin/sh -c 'sleep 30' >/dev/null
w kill --all >/dev/null
expect_not_contains "$(w ls --running)" "clean-" "kill --all"
w rm clean-c >/dev/null
w rm clean-d >/dev/null
ok "end every terminal -> wells kill --all"

project="$COMPAT_TMP/team-project"
mkdir -p "$project"
w team create compat-team --cwd "$project" --notes "compat check" >/dev/null
w team spawn compat-team --agent shell --name compat-worker --task "idle" -- /bin/sh -c 'sleep 30' >/dev/null
expect_contains "$(w team status compat-team)" "compat-worker" "team status"
w kill compat-worker >/dev/null
expect_rc 0 "team member exit" w wait compat-worker --state exited --timeout 5
expect_contains "$(w team ls)" "compat-team" "team after last member exits"
ok "team lifecycle -> wells team create|spawn|status; the App archives a team whose last member exits, the CLI keeps it listed"
w rm compat-worker >/dev/null

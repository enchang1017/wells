#!/bin/sh
. "$(dirname "$0")/lib.sh"

project="$COMPAT_TMP/project"
mkdir -p "$project/.wells/templates"
cat >"$project/.wells/templates/compat-reviewer.md" <<'TPL'
---
description: Compat reviewer stub
agent: shell
command: ["/bin/sh", "-c", "printf 'TASK:%s\n' \"$1\"; sleep 30", "compat-reviewer"]
first_message_mode: arg
---
Review only the named file.
TPL

expect_contains "$(w template ls --cwd "$project")" "compat-reviewer" "hc templates"
ok "hc templates -> wells template ls"

launch=$(w template run compat-reviewer "check src/x.rs" --bg --name tpl-review --cwd "$project" --json)
expect_contains "$launch" '"sent": true' "hc run <template> <task>"
wait_for_screen tpl-review "check src/x.rs"
ok "hc run <template> <task> -> wells template run <name> <task> --bg (first_message.sent)"

w run --bg --name keep-me --preserve -- /bin/sh -c 'sleep 30' >/dev/null
expect_contains "$(w preserve keep-me --json)" '"preserved": true' "hc keep"
ok "hc keep <t> / run --keep -> wells preserve <t> --on / wells run --preserve"

expect_rc 0 "recover dry run" w recover --dry-run --json
expect_contains "$(cat "$COMPAT_TMP/last.out")" "keep-me" "recover dry run"
ok "hc keep recovery -> wells recover [--dry-run]"

expect_contains "$(w history -n 5)" "tpl-review" "history"
ok "hc ls --all history -> wells history (works without the daemon)"

w rm --force tpl-review >/dev/null
w rm --force keep-me >/dev/null

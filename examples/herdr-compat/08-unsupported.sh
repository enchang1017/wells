#!/bin/sh
. "$(dirname "$0")/lib.sh"

rejects() {
  kind=$1
  herdr=$2
  alternative=$3
  shift 3
  run_rc w "$@"
  [ "$LAST_RC" -eq 2 ] || fail "$herdr: expected wells $* to be rejected with exit 2, got $LAST_RC"
  printf '%s %s -> %s\n' "$kind" "$herdr" "$alternative"
}

lacks_flag() {
  kind=$1
  herdr=$2
  alternative=$3
  subcommand=$4
  flag=$5
  expect_not_contains "$(w "$subcommand" --help)" " $flag " "$herdr"
  printf '%s %s -> %s\n' "$kind" "$herdr" "$alternative"
}

rejects renamed "hc keys <t> <keys>" "wells send <t> --keys <k1,k2>" keys t1 enter
rejects renamed "hc wait --children all|any" "wells supervise --parent <t> [--any]" wait --children all
rejects renamed "hc wait <t> --output X" "wells supervise <t> --match X" wait t1 --output ready
rejects renamed "hc keep <t>" "wells preserve <t> --on" keep t1
rejects renamed "hc templates" "wells template ls" templates
rejects partial "hc get <t>" "wells ls --json or wells logs <t>" get t1
rejects partial "hc interrupt <t>" "wells send <t> --keys ctrl-c, then wells wait <t>" interrupt t1
rejects partial "hc send --wait <t> <text>" "wells send <t> <text>; wells wait <t>" send --wait t1 hi
rejects partial "hc put <t> <file>" "wells file send <src> <dest> [--machine <alias>]" put t1 ./file
rejects partial "hc server restart" "wells server stop; wells server start" server restart
rejects partial "hc connect" "wells transport stdio (Wells framing, not the hc API)" connect
rejects unsupported "hc update" "reinstall the signed release (ADR-0027)" update
lacks_flag partial "hc run --outlive-parent" "children always outlive their parent" run --outlive-parent
lacks_flag partial "hc run --timeout S" "wells exec --timeout-ms MS (ends the command instead of detaching)" run --timeout
lacks_flag unsupported "hc run --rm" "wells rm <t> after collecting the result" run --rm
lacks_flag unsupported "hc run --on <machine>" "wells exec --machine <alias> for non-interactive commands" run --on

#!/usr/bin/env bash
# Prints the arguments that make `cargo test --workspace` run one part of the integration tests,
# such as `--test pull --test undo`. CI runs the parts at the same time.
#
# The parts are worked out from the files in crates/*/tests, so a new test is in one of them
# without being named anywhere. They hold about as many tests each. A name that two crates share
# selects both, so it counts once, with the tests of both.
#
# Usage: test-part.sh 2/3    the second of three
set -euo pipefail

cd "$(dirname "$0")/.."

part="${1%%/*}" parts="${1##*/}"
if ! [[ "${1:-}" =~ ^[1-9][0-9]*/[1-9][0-9]*$ ]] || [ "$part" -gt "$parts" ]; then
  echo "usage: test-part.sh PART/PARTS, such as 2/3" >&2
  exit 2
fi

shopt -s nullglob
for file in crates/*/tests/*.rs crates/*/tests/*/main.rs; do
  name="$(basename "$file" .rs)"
  [ "$name" != main ] || name="$(basename "$(dirname "$file")")"
  # A file without a test still has to compile. `|| true`: grep fails when it counts none.
  echo "$name $(grep -c '^ *#\[test\]' "$file" || true)"
done | awk '
  { count[$1] += $2 }
  END { for (name in count) print count[name] + 1, name }
' | LC_ALL=C sort -k1,1nr -k2,2 | awk -v part="$part" -v parts="$parts" '
  # The largest first, each to the part that has the least.
  {
    least = 1
    for (p = 2; p <= parts; p++) if (held[p] + 0 < held[least] + 0) least = p
    held[least] += $1
    if (least == part) { printf "%s--test %s", found ? " " : "", $2; found = 1 }
  }
  END {
    if (!found) { print "test-part.sh: nothing is left for part " part > "/dev/stderr"; exit 1 }
    print ""
  }
'

#!/usr/bin/env bash
# Shows that test-part.sh puts every integration test in one part and no more, that CI runs all of
# the parts, and that it refuses what it can't answer.
set -euo pipefail
cd "$(dirname "$0")/.."
script=scripts/test-part.sh
ci=.github/workflows/ci.yml
failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }

all="$(
  for file in crates/*/tests/*.rs crates/*/tests/*/main.rs; do
    [ -f "$file" ] || continue
    name="$(basename "$file" .rs)"
    [ "$name" != main ] || name="$(basename "$(dirname "$file")")"
    echo "$name"
  done | LC_ALL=C sort -u
)"
[ -n "$all" ] || fail "no integration tests were found"

for parts in 1 2 3 5; do
  got="$(for part in $(seq "$parts"); do "$script" "$part/$parts"; done |
    sed 's/--test //g' | tr ' ' '\n' | LC_ALL=C sort)"
  [ "$got" = "$all" ] ||
    fail "$parts parts don't hold each test once: $(diff <(echo "$all") <(echo "$got") || true)"
done

# A part that CI leaves out would be tests that nobody runs, and nothing else would say so.
run="$(sed -n 's/^ *- part: \([1-9][0-9]*\/[1-9][0-9]*\)$/\1/p' "$ci")"
parts="$(echo "$run" | grep -c . || true)"
wanted="$(for part in $(seq "$parts"); do echo "$part/$parts"; done)"
if [ "$parts" -eq 0 ] || [ "$run" != "$wanted" ]; then
  fail "$ci runs these parts, which aren't all of them: $run"
fi

for wrong in "" 0/3 4/3 3 a/b 1/0; do
  if "$script" "$wrong" >/dev/null 2>&1; then fail "'$wrong' was taken for a part"; fi
done

[ "$failures" -eq 0 ] || exit 1
echo "ok: $(echo "$all" | wc -l) integration tests, each in one of the $parts parts that CI runs"

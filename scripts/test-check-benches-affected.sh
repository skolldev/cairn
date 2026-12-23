#!/usr/bin/env bash
# Shows that check-benches-affected.sh skips only what the benches can't use, counts everything else,
# follows a dependency added later, and fails on bad input. Needs cargo and jq.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
guard="$here/check-benches-affected.sh"
failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }

work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT
cd "$work"
git init --quiet
commit() { git add -A && git -c user.name=t -c user.email=t@t commit --quiet -m "$1"; }

# benched -> used, benched -(dev)-> helper, ui -> benched. Nothing benched uses ui.
crate() {
  mkdir -p "crates/$1/src"
  echo "pub fn a() {}" >"crates/$1/src/lib.rs"
  printf '[package]\nname = "%s"\nversion = "0.0.0"\nedition = "2021"\n%s\n' "$1" "$2" >"crates/$1/Cargo.toml"
}
printf '[workspace]\nresolver = "2"\nmembers = ["crates/*"]\n' >Cargo.toml
crate used ""
echo "pub fn only_moved_whole() {}" >crates/used/src/extra.rs
crate helper ""
crate benched $'[dependencies]\nused = { path = "../used" }\n[dev-dependencies]\nhelper = { path = "../helper" }'
crate ui $'[dependencies]\nbenched = { path = "../benched" }'
mkdir -p docs scripts .claude crates/benched/tests/common
echo "" >crates/benched/tests/one.rs
echo "" >crates/benched/tests/common/mod.rs
echo a >docs/notes.md
echo a >README.md
echo a >scripts/run.sh
echo a >scripts/bench-run.sh
echo a >scripts/fixtures.sh
echo a >.claude/skill.md
cargo generate-lockfile --offline --quiet
commit base
base="$(git rev-parse HEAD)"

# expect <exit status> <what it shows> [path it must name]
expect() {
  set +e
  out="$("$guard" "$base" benched 2>&1)"
  status=$?
  set -e
  [ "$status" -eq "$1" ] || fail "$2: expected exit $1, got $status: $out"
  [ -z "${3:-}" ] || grep -qxF "affected by: $3" <<<"$out" || fail "$2: didn't name $3: $out"
  git reset --quiet --hard "$base"
}
touches() { echo "// changed" >>"$1"; commit "$1"; }

expect 3 "nothing changed"
touches docs/notes.md; expect 3 "docs"
touches README.md; expect 3 "a Markdown file at the root"
touches crates/ui/src/lib.rs; expect 3 "a crate that uses the benched one"
touches crates/benched/src/lib.rs; expect 0 "the benched crate" crates/benched/src/lib.rs
touches crates/used/src/lib.rs; expect 0 "a dependency" crates/used/src/lib.rs
touches crates/helper/src/lib.rs; expect 0 "a dev-dependency" crates/helper/src/lib.rs
touches crates/benched/tests/one.rs; expect 3 "a test file"
touches crates/benched/tests/common/mod.rs; expect 0 "what tests and benches share" crates/benched/tests/common/mod.rs
touches scripts/run.sh; expect 3 "a script the bench job doesn't run"
touches scripts/bench-run.sh; expect 0 "a bench script" scripts/bench-run.sh
touches scripts/fixtures.sh; expect 0 "the fixtures script" scripts/fixtures.sh
touches .claude/skill.md; expect 3 "agent files"
echo "# changed" >>Cargo.lock; commit lock; expect 0 "Cargo.lock" Cargo.lock
mkdir new; echo a >new/file; commit new; expect 0 "a directory it doesn't know" new/file
echo a >crates/used/notes.md; commit notes; expect 0 "Markdown inside a crate the benches use" crates/used/notes.md

# Moved from a benched crate to one that isn't: the old path still counts.
git mv crates/used/src/extra.rs crates/ui/src/extra.rs
commit move; expect 0 "a move out of a benched crate" crates/used/src/extra.rs

# ui changes along with the benched crate starting to use it.
crate ui ""
crate benched $'[dependencies]\nui = { path = "../ui" }'
cargo generate-lockfile --offline --quiet
commit depend; expect 0 "a crate the benched one now uses" crates/ui/Cargo.toml

# Bad input is an error, never a skip.
status=0; "$guard" "$base" gone >/dev/null 2>&1 || status=$?
[ "$status" -eq 2 ] || fail "expected 2 for a package that isn't there, got $status"
status=0; "$guard" 0000000000000000000000000000000000000000 benched >/dev/null 2>&1 || status=$?
[ "$status" -eq 2 ] || fail "expected 2 for an unknown base, got $status"
status=0; "$guard" "$base" >/dev/null 2>&1 || status=$?
[ "$status" -eq 2 ] || fail "expected 2 with no package, got $status"

[ "$failures" -eq 0 ] || { echo "$failures failure(s)" >&2; exit 1; }
echo "ok: check-benches-affected.sh skips only what the benches can't use, and fails on bad input"

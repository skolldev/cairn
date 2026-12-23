#!/usr/bin/env bash
# Decides, before anything is built, whether what changed since a base commit could change the
# benches' timings, so CI can skip building them twice. It only skips what is known not to matter:
#   - docs, .claude/ and Markdown at the root
#   - crates the benched ones don't depend on
#   - a crate's test files, but not a directory in tests/: the benches share tests/common
#   - scripts, except those the bench job runs: any with `bench` in the name, and the two below
# Anything else counts, such as Cargo.lock, the workflow or a new directory. check-bench-binaries.sh
# decides more exactly, after both builds.
#
# Usage: check-benches-affected.sh <base commit> <benched package...>
# Run from the workspace root, inside the head commit's checkout. Needs cargo and jq.
# Exit: 0 something could change them; 3 nothing could; 2 bad input.
set -euo pipefail

[ "$#" -ge 2 ] || { echo "usage: $0 <base commit> <benched package...>" >&2; exit 2; }
base="$1"
shift
git rev-parse --verify --quiet "$base^{commit}" >/dev/null ||
  { echo "error: $base is not a commit" >&2; exit 2; }

# Each workspace crate's directory that no benched package reaches through path dependencies of any
# kind, relative to the root. Read from cargo, so a new dependency counts from the commit adding it.
# Fails if a benched package isn't in the workspace: a renamed one must not make everything skip.
unrelated="$(cargo metadata --format-version 1 --no-deps --locked | jq -r '
  def slashes: gsub("\\\\"; "/");
  def reach($deps): . as $seen | ($seen + [$seen[] | $deps[.][]?] | unique) as $all |
    if $all == $seen then $seen else $all | reach($deps) end;
  (.workspace_root | slashes) as $root |
  [.packages[] | {name, dir: (.manifest_path | slashes | rtrimstr("/Cargo.toml")),
                  deps: [.dependencies[].path // empty | slashes]}] as $crates |
  ($crates | map({key: .dir, value: .deps}) | from_entries) as $deps |
  ($ARGS.positional | map(. as $name | $crates | map(select(.name == $name).dir) | first //
    error("no package \($name) in the workspace")) | unique | reach($deps)) as $benched |
  $crates[].dir | select(IN($benched[]) | not) | ltrimstr($root + "/")' --args "$@" | tr -d '\r')" ||
  { echo "error: can't tell which crates the benches use" >&2; exit 2; }

changed="$(git -c core.quotepath=off diff --name-only --no-renames "$base" HEAD)"
affecting=()
while IFS= read -r path; do
  [ -n "$path" ] || continue
  case "$path" in
    docs/* | .claude/* | .gitignore) continue ;;
    scripts/*bench* | scripts/clean-workspace-crates.sh | scripts/fixtures.sh) ;;
    scripts/*) continue ;;
    */*) ;;
    *.md) continue ;;
  esac
  [[ "$path" =~ ^crates/[^/]+/tests/[^/]+\.rs$ ]] && continue
  skip=no
  while IFS= read -r dir; do
    if [ -n "$dir" ] && [[ "$path" == "$dir"/* ]]; then skip=yes; fi
  done <<<"$unrelated"
  [ "$skip" = yes ] || affecting+=("$path")
done <<<"$changed"

if [ "${#affecting[@]}" -eq 0 ]; then
  echo "unaffected: nothing changed since $base that the benches could use"
  exit 3
fi
printf 'affected by: %s\n' "${affecting[@]}"

#!/usr/bin/env bash
# Checks the disk image in dist/ as a user gets it: mounts it and looks at the app inside.
#
# Usage: check.sh <version>
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
version="${1:?usage: check.sh <version>}"
image="dist/Cairn-$version-macos-universal.dmg"

fail() { echo "check failed: $1" >&2; exit 1; }

mount="$(mktemp -d)"
scratch="$(mktemp -d)"
hdiutil attach "$image" -nobrowse -readonly -mountpoint "$mount" > /dev/null
trap 'hdiutil detach "$mount" -force > /dev/null; rm -rf "$scratch"' EXIT
app="$mount/Cairn.app"

[ -L "$mount/Applications" ] || fail "the image has no link to Applications"
plutil -lint "$app/Contents/Info.plist" > /dev/null || fail "Info.plist isn't valid"
! grep -q '@' "$app/Contents/Info.plist" || fail "Info.plist has a placeholder left in it"
[ -s "$app/Contents/Resources/THIRD-PARTY-LICENCES.txt" ] || fail "the licences are missing"
iconutil --convert iconset --output "$scratch/cairn.iconset" "$app/Contents/Resources/cairn.icns" ||
  fail "the icon doesn't read"

minimum="$(plutil -extract LSMinimumSystemVersion raw "$app/Contents/Info.plist")"
helpers=(crates/*/src/bin/cairn-*.rs)
[ -f "${helpers[0]}" ] || fail "no helper programs to look for"
for program in cairn "${helpers[@]}"; do
  program="$(basename "$program" .rs)"
  file="$app/Contents/MacOS/$program"
  [ -x "$file" ] || fail "$program is missing"
  for arch in arm64 x86_64; do
    lipo "$file" -verify_arch "$arch" || fail "$program has no $arch build"
    [ "$(vtool -arch "$arch" -show-build "$file" | awk '$1 == "minos" || $1 == "version" { print $2; exit }')" = "$minimum" ] ||
      fail "$program's $arch build isn't for macOS $minimum"
  done
  # Anything outside the system would be missing on another Mac.
  ! otool -L "$file" | tail -n +2 | grep -vE '^[^[:space:]]|^[[:space:]]+(/usr/lib/|/System/Library/)' ||
    fail "$program needs a library macOS doesn't have"
done
codesign --verify --strict --deep "$app" || fail "the signature isn't valid"

for helper in "${helpers[@]}"; do
  helper="$(basename "$helper" .rs)"
  status=0
  "$app/Contents/MacOS/$helper" < /dev/null > /dev/null 2>&1 || status=$?
  # 126 and up: it couldn't run, or a signal ended it.
  [ "$status" -lt 126 ] || fail "$helper doesn't start ($status)"
done
echo "ok: $image"

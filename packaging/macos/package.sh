#!/usr/bin/env bash
# Builds dist/Cairn.app, for both Apple Silicon and Intel, and the disk image that holds it.
#
# Without these variables the app is signed ad hoc: it runs, but macOS makes whoever downloads it
# allow it by hand (docs/install.md).
#   CODESIGN_IDENTITY   a "Developer ID Application" identity in the keychain
#   NOTARY_KEY, NOTARY_KEY_ID, NOTARY_ISSUER   an App Store Connect API key: the .p8 file's path,
#                       its id and its issuer. They need CODESIGN_IDENTITY too.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

# What GPUI compiles its shaders for. Rust and the C in its crates follow this variable.
export MACOSX_DEPLOYMENT_TARGET=12.0
targets=(aarch64-apple-darwin x86_64-apple-darwin)

# Every program in a crate's src/bin named cairn-* is a helper that ships beside the app.
programs=(cairn)
packages=(-p cairn-app)
for source in crates/*/src/bin/cairn-*.rs; do
  [ -f "$source" ] || { echo "error: no helper programs found under crates/*/src/bin" >&2; exit 1; }
  programs+=("$(basename "$source" .rs)")
  crate="${source#crates/}"
  packages+=(-p "cairn-${crate%%/*}")
done
bins=()
for program in "${programs[@]}"; do bins+=(--bin "$program"); done

rustup target add "${targets[@]}"
for target in "${targets[@]}"; do
  cargo build --release --locked --target "$target" "${packages[@]}" "${bins[@]}"
done

version="$(cargo metadata --locked --no-deps --format-version 1 |
  python3 -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "cairn-app"))')"
built="${CARGO_TARGET_DIR:-target}"
name="Cairn-$version-macos-universal"
app=dist/Cairn.app
rm -rf "$app" dist/symbols
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist/symbols

for program in "${programs[@]}"; do
  slices=()
  for target in "${targets[@]}"; do slices+=("$built/$target/release/$program"); done
  lipo -create "${slices[@]}" -output "$app/Contents/MacOS/$program"
done
# What a crash report's addresses mean, kept apart from the app, which then doesn't need it.
dsymutil "$app/Contents/MacOS/cairn" -o dist/symbols/cairn.dSYM
for program in "${programs[@]}"; do strip -S "$app/Contents/MacOS/$program"; done
ditto -c -k --keepParent dist/symbols/cairn.dSYM "dist/$name-symbols.zip"

# macOS wants numbers alone: 0.2.0-rc.1 is 0.2.0 there.
sed -e "s/@VERSION@/${version%%-*}/" -e "s/@MINIMUM@/$MACOSX_DEPLOYMENT_TARGET/" \
  packaging/macos/Info.plist > "$app/Contents/Info.plist"
cp assets/icon/cairn.icns "$app/Contents/Resources/cairn.icns"
python3 packaging/notices.py "$app/Contents/Resources/THIRD-PARTY-LICENCES.txt" "${targets[@]}"

# Inside out: the app's own signature covers the helpers'.
if [ -n "${CODESIGN_IDENTITY:-}" ]; then
  sign=(codesign --force --options runtime --timestamp --sign "$CODESIGN_IDENTITY")
else
  sign=(codesign --force --sign -)
fi
for program in "${programs[@]:1}"; do
  "${sign[@]}" --identifier "io.github.skolldev.cairn.$program" "$app/Contents/MacOS/$program"
done
"${sign[@]}" "$app"

image="dist/$name.dmg"
contents="$(mktemp -d)"
trap 'rm -rf "$contents"' EXIT
ditto "$app" "$contents/Cairn.app"
ln -s /Applications "$contents/Applications"
# hdiutil sometimes finds its own image still busy, on CI most of all.
for attempt in 1 2 3 4 5; do
  hdiutil create -volname Cairn -srcfolder "$contents" -fs HFS+ -format UDZO -ov "$image" && break
  [ "$attempt" -lt 5 ] || exit 1
  sleep 3
done

if [ -n "${CODESIGN_IDENTITY:-}" ]; then
  codesign --timestamp --sign "$CODESIGN_IDENTITY" "$image"
  if [ -n "${NOTARY_KEY:-}" ]; then
    xcrun notarytool submit "$image" --wait \
      --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER"
    xcrun stapler staple "$image"
  fi
fi

packaging/macos/check.sh "$version"

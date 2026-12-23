# Packaging

| | Builds | Checks |
| --- | --- | --- |
| Windows | `packaging/windows/package.ps1` | `packaging/windows/check.ps1` |
| macOS | `packaging/macos/package.sh` | `packaging/macos/check.sh` |

Each builds in release, puts its packages in `dist/`, and then checks them as a user gets them. On Windows, the installer needs [Inno Setup 6](https://jrsoftware.org/isinfo.php). Without it you get the portable zip alone. `check.ps1 -Install` also installs and uninstalls Cairn for real, so it's meant for CI: it refuses to run where Cairn is already installed.

**Helpers.** Cairn runs small programs of its own and looks for them beside itself. Every `crates/*/src/bin/cairn-*.rs` is taken for one, so a new helper needs no change here. The checks fail on a package that lacks one, or in which one doesn't start.

**The icon** is drawn in `assets/icon/*.svg`. After changing it, run `assets/icon/build.py` and commit what it makes.

**Licences.** `notices.py` collects the licences of every crate in the packages, and fails on one that asks for more than being listed.

## Releasing

1. Set `version` in the root `Cargo.toml`, run `cargo check` so that `Cargo.lock` follows, and commit both.
2. Start the **Release** workflow by hand on that commit. It makes the packages as artifacts of the run and no release. Install them on both systems and try them.
3. Tag the commit `v` and the version, such as `v0.2.0`, and push the tag. The workflow builds again and drafts a release with the packages and their checksums. A version like `0.2.0-rc.1` is marked as a prerelease.
4. Edit the notes, and publish the draft.

## Signing on macOS

Without secrets the app is signed ad hoc, and macOS makes users allow it by hand (`docs/install.md`). To sign and notarise it, join the Apple Developer Program and add these repository secrets:

| Secret | What it holds |
| --- | --- |
| `APPLE_CERTIFICATE_P12` | a Developer ID Application certificate with its key, as base64 |
| `APPLE_CERTIFICATE_PASSWORD` | that file's password |
| `APPLE_API_KEY_P8` | an App Store Connect API key, as the text of its `.p8` file |
| `APPLE_API_KEY_ID`, `APPLE_API_ISSUER` | the key's id and its issuer |

The first two sign, and the rest notarise. No secret signs the Windows packages: nothing here does that yet.

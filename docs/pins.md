# Pins

The exact versions Cairn builds on, why each is pinned, and the checks done before pinning. Upgrading any of these is a deliberate change with its own commit, which updates this file.

| What | Pin | Where |
| --- | --- | --- |
| Rust | 1.100.0 | `rust-toolchain.toml`, and `rust-version` in `Cargo.toml` |
| gix, gix-diff | `gix =0.91.0`, with `gix-diff =0.71.0` | `Cargo.toml` `[workspace.dependencies]` |
| gpui | `gpui =0.3.0`, with `gpui_platform =0.3.0` | same |
| gpui-component | `gpui-component =1.1.0`, with its `gpui-pre` feature | same |
| notify | `notify 9.0.1`, by `Cargo.lock` | same |
| ureq, rustls | `ureq 3.6.0`, `rustls 0.23.49`, by `Cargo.lock` | same |
| Everything else | `Cargo.lock` | committed |

Only `cairn-app` may depend on GPUI. `scripts/check-gpui-free.sh` enforces it in CI, for normal, build and dev dependencies on every target, so a test can't pull GPUI in either. `scripts/test-check-gpui-free.sh` runs in CI too. It shows the check failing on deliberate direct, transitive, dev-only and build-only violations, and failing closed when `cargo tree` itself fails. On 2026-11-07 the same deliberate violation was made in the real workspace (`gpui` added to `cairn-core`): the check exited 1 with 84 violations, one per GPUI crate reached through each crate that depends on `cairn-core`.

CI's actions (`actions/checkout@v5`, `Swatinem/rust-cache@v2`) and runners (`macos-latest`, `windows-latest`) follow their tags on purpose. They don't change what Cairn compiles. The toolchain and the lockfile do, and both are pinned.

## Rust 1.100.0

GPUI 0.3.0's own toolchain, and the oldest that compiles it: `gpui` uses `drop_guard` and `gpui-macros` uses `trim_prefix_suffix`, both still unstable in 1.99.1. GPUI promises no minimum Rust version and tracks the latest stable, so expect a GPUI upgrade to bring a Rust upgrade.

Cargo 1.100 moved what it builds from `target/<profile>/deps/` to `target/<profile>/build/<package>/<hash>/out/`. Its docs call that layout internal and free to change, so check these on every Rust upgrade:

- `cairn-write`'s runner finds `cairn-askpass` from a test binary by that shape (`crates/write/src/askpass.rs`). If it changes, five of `cairn-write`'s askpass tests fail. The shipped app isn't affected, because the helper sits beside it.
- `scripts/bench-sources.sh` finds a binary's dep-info there. It still knows `deps/`, because CI runs it on the base commit's build too.

## gix 0.91.0

Checked 2026-12-23. The first release with the topo walk and status fixes that 0.90.0 lacks (#3). Until it shipped, the pin was the git revision #11 measured, bc4d813. Both crates were published 2026-11-22 from gitoxide `541b4db0a59644b617a8b706b83af23e0b17f7f3` (each crate's `.cargo_vcs_info.json`), which is 192 commits ahead of bc4d813 and 0 behind.

- **One gix-diff.** gix 0.91.0 depends on `gix-diff ^0.71.0`, so the two pins resolve to the same crate. Upgrade them together: a gix-diff from another 0.x would build a second copy, and its types wouldn't match gix's. `cargo tree --workspace -i gix-diff` shows one version.
- **Features.** Cairn uses both crates' defaults. Every default feature of gix at bc4d813 is still on. 0.91.0 adds one, `unstable`, which only gates the `gix::fs` re-export.
- **MSRV.** gix now needs Rust 1.95.
- **What changed under Cairn.** A directory walk no longer fails on a directory it can't read. `docs/gix-notes.md` has that and the other facts, checked again at 0.91.0.
- **No slower.** `crates/repo`'s `reads` bench on Windows, both pins alternating on one machine: the kernel's gix walk and refs within 6% and none slower, and the small fixture's refs and Open slower in only 2 of 8 pairs each. CI's macOS runner is too noisy to say: one run had Open 35% to 50% slower, and a rerun of the same commit had it 7% faster.

## notify 9.0.1

Checked 2026-12-26. The version gpui-component builds too, so there is one copy. **Don't go below 9.0.0**: on Windows, 8.2.1 can hang whoever stops a watch, and its changelog names no 8.x release with the fix.

- **The hang.** `stop_watch` closed the directory's handle while a finished read could still be queued. That read's callback then asked for the next changes on the closed handle, whose number Windows may have given to another file by then. Whoever had that file open waited for ever: a test that deleted its directory, or one of Cairn's own reads, and with it closing the repository.
- **How it showed.** `untracked_shapes` and `history` hung in CI. Repeated on Windows runners with a debugger ready, they hung in 6 of 190 runs at v0.0.2 and 12 of 296 at 8fba6a7. In all 18, notify's thread was stuck in such a callback, asking for the next changes.
- **The fix** is [notify #1051](https://github.com/notify-rs/notify/pull/1051), in 9.0.0: a stopped watch asks for nothing more, and its handle is closed only after its last read.

## GPUI: Zed's own releases

Moved 2026-12-23 from `gpui-pre =0.3.11`, a snapshot of Zed's GPUI republished under one crates.io owner, to Zed's own `gpui =0.3.0` (2026-12-09).

- **Zed publishes it.** GPUI has its own repository, [zed-industries/gpui](https://github.com/zed-industries/gpui), and every `gpui*` 0.3.0 crate in `Cargo.lock` is owned on crates.io by Zed's maintainers and its GitHub publishing workflow.
- **It isn't 1.0.** GPUI's README calls it pre-1.0, with breaking changes in any release, and about 48 are already queued for the next one. Keep the exact pins.
- **gpui-component sets the pace.** 1.1.0 pins `gpui =0.3.0` exactly, and takes GPUI releases that change its API only in its own minor releases. Don't move `gpui` ahead of it.
- **The `gpui-pre` feature selects Zed's `gpui`.** gpui-component kept the name for compatibility. With `default-features = false`, it has to be asked for.

`gpui-component` is used rather than its umbrella crate `gpui-kit`, because the commit-box spike (#10) proved `gpui-component =0.9.0` with `default-features = false`. That spike hasn't been repeated on 1.1.0, whose inputs changed since, IME handling included. Repeat its checks when the commit box is built.

## ureq and rustls

Added with pull requests (ADR 0017), and used by `cairn-forge` alone. Their versions follow `Cargo.lock`, but their features are chosen, so check these on an upgrade:

- **ring, and not aws-lc-rs.** `cairn-forge` asks for `rustls-no-provider` and hands ureq ring's provider itself. rustls' default provider needs CMake to build. `cargo tree --workspace --target all -i aws-lc-rs` finds no such package. The version of rustls ureq depends on has to be this one, or the provider's type doesn't fit.
- **The system's certificates.** `platform-verifier` has the OS judge a certificate, so a company's own authority works. ureq's default is a list compiled in.
- **Redirects are Cairn's.** ureq follows none (`max_redirects(0)`), because its rule for what a sign-in may go along with leaves out the port. `crates/forge/src/http.rs` follows them on the same origin only.
- **About 5.7 MB** more in the Apple Silicon app without its debug information, 41.5 MB to 47.2 MB, for all of the pull requests and not these crates alone. Measured 2026-12-26.

## GPUI's dispatcher and the lanes' QoS

Checked 2026-11-08 at `gpui-pre 0.3.11`, in `gpui-pre-apple`'s `dispatcher.rs`, before choosing QoS classes for the `repo` crate's lanes (ADR 0001). Checked again 2026-12-23: `gpui_platform_apple` 0.3.0's copy is identical. GPUI runs UI work on the main thread (user-interactive), and sends High, Medium and Low background work to libdispatch's global queues of those priorities, which map to the user-initiated, default and utility classes. So the Interactive lane runs at user-initiated, level with GPUI's High work, and the Background lane at utility, level with its Low work. Neither competes with drawing. Re-check this on any GPUI upgrade. `Qos` in `crates/repo/src/scheduler.rs` holds the choice. A lane's QoS covers its own thread only: nothing here checks what class a git process it starts runs at.

## gpui-pre-macros against Zed's gpui-macros

`gpui-component` 1.1.0 still depends on `gpui-pre-macros =0.3.16`, the only `gpui-pre` crate left in `Cargo.lock`. It's a proc macro, so it runs at build time. Compared 2026-12-23 with Zed's `gpui-macros 0.3.0`, file by file, ignoring `gpui::` against `::gpui::` paths:

- Every entry point passes its output through an added `gpui_pre_facade_paths::rewrite`, which rewrites `gpui::` paths to the `gpui-kit` facade when one is present. Cairn has none, so tokens come back unchanged. This is the same change as in 0.3.11.
- The rest is how the test and bench macros name `rand` and `criterion`, formatting, and doc comments.

Repeat this for every gpui-component upgrade until it drops the crate. The full diff of all 20 `gpui-pre` 0.3.11 crates against zed@f816e1f is in this file's history.

## gpui-component's font check cost Launch about 140 ms on macOS

**Fixed upstream in gpui-component 0.13.0** ([#4354](https://github.com/longbridge/gpui-kit/pull/4354)), which resolves the few families it needs instead of listing them all. Confirmed in 1.1.0's source (`theme/mono_font.rs`) on 2026-12-23, but Launch hasn't been re-measured on a Mac yet. Do that with `cargo run --release -p cairn-budget -- trace --only launch`: the "GPUI app launched" to "window created" step held the cost. Then tighten the Launch Budget in the plan. What follows is what was found at 0.9.0.

Found 2026-11-10 at `gpui-component =0.9.0` (#83). `gpui_component::init` takes about 148 ms on the M3 Max, before Cairn's window exists, and almost all of it is `theme::init`. Its `Theme::change` checks that `.SystemUIFont` and the default monospace family (Menlo on macOS) are installed, so it can fall back when they're not. To check, it lists every installed font through GPUI's `all_font_names()` (`theme/mono_font.rs`, `installed_font_names`, also used by `theme/system_font.rs`).

- **The listing is the cost, and no one-off warm-up.** It took about 144 ms each time it ran, even straight after another listing. Loading `.SystemUIFont` itself, which is all the first paint needs, took 3 to 5 ms.
- **Without it, Launch passes.** A throwaway build whose `installed_font_names` returned what this Mac's listing finds of those families moved every phase after the window about 135 ms earlier, the first presented frame included. `trace --only launch` read 245.4 ms against 378.6 ms. `scripts/budget.sh run --only launch` passed the Budget of the day: 249.4 ms against under 300, worst sample 304.1 ms against 400. The stock build missed on both counts the same day. The plan moved Launch to under 400 ms for this reason, until a fix lands.
- **Moving it wouldn't do it.** Cairn calls `gpui_component::init` before opening the window. Calling it after the first paint would still block the main thread before the first Snapshots are drained, and the frame `run` times has always been the first with every Slot's answer. The result is cached inside gpui-component, and its font functions aren't public, so Cairn can't run the listing on another thread either.

## After a GPUI upgrade: the macOS terminate guard

`crates/app/src/terminate.rs` adds `applicationShouldTerminate:` to GPUI's private `GPUIApplicationDelegate` class, and GPUI's test platform can't reach it. Check by hand that an app-level quit still takes the close flow: run `RUST_LOG=info target/debug/cairn <repo>`, then send it a quit as the Dock does:

```bash
osascript -l JavaScript -e "ObjC.import('AppKit'); \$.NSRunningApplication.runningApplicationWithProcessIdentifier(<pid>).terminate"
```

At `gpui` 0.3.0 the class is still there by that name, without the method (read in its source, 2026-12-23). The check by hand hasn't been done at 0.3.0 yet.

It passes if the trace shows `kind="quit"` before the app exits. An app that exits with no such line has lost the guard, and an error at launch means the class has gone.

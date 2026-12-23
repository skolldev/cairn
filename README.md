<img src="assets/icon/cairn.svg" width="96" alt="">

# Cairn

A native desktop git client for Windows and macOS, written in Rust. It draws its own window with [GPUI](https://github.com/zed-industries/gpui), so there is no web view in it.

Cairn is young: its layout still changes, and there may be no release yet.

## What it does

- **Sidebar:** local branches, remote branches, tags and stashes. Double-click a branch to switch to it.
- **Commit graph:** every branch's history in lanes, with the working tree as the top row.
- **Staging:** by file, hunk or single line, beside the commit message.
- **Diffs:** unified or side by side, with syntax highlighting. They match what `git diff` shows.
- **Everyday git:** commit, branch, merge, rebase, cherry-pick, stash and tag. A merge or rebase that stops on a conflict is resolved right there, with both sides above and the result below, or in your `git mergetool`.
- **Remotes:** fetch, pull and push, with the credential helper and SSH keys git already uses, or a token for GitHub and Azure DevOps.

What you change in a terminal shows up in Cairn by itself, so the two work side by side.

It has no pull requests, no interactive rebase and no submodule management.

## Speed is the goal

Every interaction has a [Budget](Git%20Client%20(GPUI%20+%20gix)%20Project%20Plan.md#performance-budgets): a time it must meet, on the Linux kernel's history where size matters. The table says which Budgets have been measured and which are still unproven. A feature that can't meet its Budget is cut or put off.

## Principles

- **No AI, no telemetry, no accounts.** Not now, and not as an option later. Cairn talks to your remotes and to nothing else.
- **Never disagree with git.** Everything that changes a repository is a run of the `git` you have installed, with your hooks, signing and config. Errors are in git's own words.
- **Protect your work.** Whatever could lose changes asks first, and pull only fast-forwards unless you say otherwise.

## Install

You need git 2.37 or newer. The packages are on the [releases page](https://github.com/skolldev/cairn/releases):

| System | Package |
| --- | --- |
| Windows 10 (1903) or 11, 64-bit | `…-windows-x64-setup.exe`, which needs no administrator rights, or the portable `…-windows-x64.zip` |
| macOS 12 or newer, Apple Silicon or Intel | `…-macos-universal.dmg` |

They aren't signed yet, so both systems warn about them the first time. [Installing Cairn](docs/install.md) says how to get past that, how to check a download, and how to open Cairn from a terminal.

Linux is best effort: there is no package, but you can build it.

## Build from source

You need [rustup](https://rustup.rs), which picks up the right Rust from `rust-toolchain.toml`, and:

- **Windows:** the Visual Studio Build Tools with the C++ workload and a Windows SDK.
- **macOS:** Xcode. The Command Line Tools alone lack the Metal compiler.

```bash
cargo build --release -p cairn-app -p cairn-write --bins
target/release/cairn path/to/a/repository
```

Build both packages, because `cairn` runs helper programs that have to sit beside it. The first build compiles GPUI and takes several minutes. To build the installer, the zip or the disk image, see [packaging/README.md](packaging/README.md).

## Keyboard shortcuts

<!-- The lead fills this in. -->

## Contributing

Start with [PRODUCT.md](PRODUCT.md) for what Cairn is and isn't, [CONTEXT.md](CONTEXT.md) for the words the code uses, and [docs/adr](docs/adr) for the decisions behind it. [CODING_STANDARDS.md](CODING_STANDARDS.md) has the review rules and how tests are written. Bugs and ideas go in [Issues](https://github.com/skolldev/cairn/issues).

```bash
scripts/install-hooks.sh      # fmt and clippy before each commit
scripts/fixtures.sh small     # a small repository to try things on
cargo run -p cairn-app -- ~/cairn-fixtures/ripgrep
cargo test-all
```

`RUST_LOG=info,cairn_repo=debug` logs each Read Job and when its Snapshot is shown. `scripts/budget.sh run` measures the Budgets on the real binary, by the rules in [docs/budget-harness.md](docs/budget-harness.md).

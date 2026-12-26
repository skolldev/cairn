# Product

<!-- impeccable:product-schema 1 -->

## Platform

desktop

Native desktop app rendered with GPUI, not a web view. macOS and Windows are equal first-class targets. Linux is best effort. This value is outside Impeccable's `web`/`ios`/`android`/`adaptive` set because none of them describes the product.

## Stack

Rust workspace of nine crates. Only `app` depends on the UI framework.

- UI: gpui-component 1.1.0, pinned exactly, which pins Zed's own `gpui` 0.3.0. Rust 1.100.0.
- Reads: gix, pinned to an exact revision, on background threads, returned as immutable snapshots. Cases gix can't handle fall back to the `git` CLI.
- Writes: the `git` CLI, as Jobs. Local write Jobs always run to completion; Network Jobs stop only when the user asks.
- Diffs: git's own patch output, parsed (ADR 0010). Pull requests: `ureq` over rustls, blocking, on threads of the `forge` crate (ADR 0017). Highlighting: Cairn's own readers for the everyday languages, and syntect for the rest (ADR 0014). No cache (ADR 0013). Watching: notify. Async: no tokio in the MVP. Jobs run on threads owned by the `repo` crate, and GPUI executors are for UI-side async only.
- Kill switch: if GPUI text input, scrolling or focus block for more than two weeks in Phase 0, GPUI is a no-go and every crate except `app` is kept. Tauri 2 + Angular must pass the same spikes first. It probably can't meet launch or 8 ms scrolling on macOS, so adopting it would mean accepting different budgets.

Full plan: `Git Client (GPUI + gix) Project Plan.md`.

## Users

**Now:** one developer, the author, using Cairn as a daily driver on GitHub and Azure DevOps repos, including a work monorepo. Their job is to browse history, stage precisely, commit, sync and move between branches all day without waiting on the tool.

**Later:** other developers, through an open source release after the MVP gate. Serving them must not weaken the daily-driver work, and it is not a reason to build first-run or onboarding before the gate.

## Product Purpose

Cairn is a git client that replaces GitKraken in daily work. It keeps the parts worth copying: a branch and ref sidebar, a commit graph, a commit and WIP panel, a diff viewer, and fetch, pull and push.

Success has one test: Cairn fully replaces GitKraken for two weeks of real work on GitHub and Azure DevOps repos, on both macOS and Windows, with no reason to open another tool. A feature count proves nothing.

## Positioning

Cairn is the fast one. Speed is defined by published budgets measured on the Linux kernel, and checked with a stopwatch against GitKraken and Sublime Merge before each phase gate. It reads through gix, writes through the real `git` CLI, and never has AI, telemetry or accounts.

When speed, absence of bloat and git fidelity conflict, speed wins. A feature that misses its budget gets cut or deferred, even if it's useful. Two limits apply: the plan's correctness gates (golden tests against git, round-trip tests on line staging) must still pass, and the Never list below is not open to trade.

## Operating Context

- Runs in long stretches beside a terminal. Changes made in the terminal must appear in the app, so the two are used together.
- Repos range from small projects to very large histories. The fixtures are a small repo and the Linux kernel (about 1.5M commits).
- Remotes are GitHub, Azure DevOps and Forgejo, reached through whatever git already has: Git Credential Manager, SSH keys, ssh-agent. App-managed tokens are a second layer. Pull requests use the same sign-in, except that an SSH key opens no forge's API: there a token is needed.
- Merge conflicts are resolved in Cairn (ADR 0015), or in the user's configured `git mergetool`. Hooks, signing and credential helpers behave exactly as they do in the terminal.
- Windows-touched repos are normal, so autocrlf, `.gitattributes` and clean filters are everyday cases.
- A client's Azure DevOps org may restrict PATs.

## Capabilities and Constraints

**MVP scope**

- Sidebar: local branches, remote branches, tags and stashes. Double-click checks out, and a remote branch becomes a tracking branch.
- Commit graph: lanes, ref badges, the working tree as the first row, instant scrolling through 100k+ commits.
- Commit and WIP panel: changed files, hunk- and line-level staging, commit message box.
- Diff viewer: unified and side-by-side, with syntax highlighting.
- Network: fetch, pull and push, with token auth for GitHub and Azure DevOps.
- Common git operations, each a thin UI over one `git` command, except Pull, which is a fetch followed by a merge or rebase. Merge, rebase, cherry-pick and revert show an in-progress banner with Continue and Abort.
- Conflict view: both sides beside each other and the result to edit below, taken by side, by line or by hand, and the rarer conflicts in plain words. The user's `git mergetool` stays a click away.

**Performance budgets** live in one table in `Git Client (GPUI + gix) Project Plan.md`, under Performance budgets. Every interaction has one, it applies on both OSes, and a phase gate passes only when its Budgets are met. This file never restates the numbers.

**Hard constraints**

- The UI thread never touches git.
- Anything that mutates the repo is done by the `git` CLI. Porcelain is never reimplemented.
- Tokens never appear in remote URLs, arguments, logs or `.git/config`.
- Minimum git version is 2.37.
- Windows parity is required. Every phase gate and budget applies to both OSes, and GPUI failing on Windows is a no-go for GPUI.

**Beyond the MVP, built since:** an interactive rebase editor (ADR 0016), undo, file history and blame, comparing commits, worktrees, submodules, repository tabs and a command palette.

**Pull requests** (ADR 0017): a dashboard of the open ones over every repository the user has a clone of, sorted by whose turn it is, and the whole flow of one in Cairn: open, review, answer, merge. On GitHub, Azure DevOps and Forgejo. Their files are compared by git, like every other diff.

**Not in Cairn:** issue trackers, provider avatars, and LFS management.

**Never:** AI commit messages, AI anything, telemetry, accounts.

**Open decisions**

- Name: Cairn comes from the repo name and is not yet confirmed as the public name.
- Open source licence and release timing.
- Accessibility target. The plan names IME and accessibility as GPUI widget gaps, and no standard has been set. gpui-kit documents AccessKit support, with open gaps. This needs a decision before public release.

## Brand Commitments

- Working name: Cairn (lowercase `cairn` in the repo).
- "No AI, no telemetry, no accounts" is a permanent product commitment and the stated reason the project exists.
- The app icon is `assets/icon/cairn.svg`: a stack of blue stones on a dark tile. The window shows the same stones without the tile. No voice guide exists yet.

## Evidence on Hand

- `Git Client (GPUI + gix) Project Plan.md` holds the scope, architecture, phases, budgets and risks.
- The product is built, and nobody has used it for daily work yet. The gate, two weeks of real work on both macOS and Windows, is still ahead. Most Budgets are still unproven. Never present a Budget as a measured result of Cairn, or as a proven win over GitKraken or Sublime Merge.
- No testimonials, screenshots, licence, pricing or adoption figures exist. Do not invent them.

## Product Principles

1. **Speed is the feature.** Every interaction has a budget. Missing it is a defect, and the feature gives way rather than the number.
2. **Never disagree with git.** Diffs match `git diff`, writes run the real CLI, and errors show git's own words. Cairn adds visibility, not new semantics.
3. **Protect the user's work.** Destructive actions confirm, pull defaults to `--ff-only`, and a tool that loses work loses all trust, however fast it is.
4. **Nothing stands between developers and their repo.** No AI, telemetry, accounts or cloud, ever. Adding a dependency on someone else's service needs a very good reason. Pull requests had one: a change isn't done until it is reviewed and in. Cairn asks a forge nothing until the user looks at pull requests, and everything else works without one.
5. **Daily use is the only test.** Scope follows what is missed while dogfooding, not what competitors list.

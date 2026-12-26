<img src="assets/icon/cairn.svg" width="96" alt="">

# Cairn

A native desktop git client for Windows and macOS, written in Rust. It draws its own window with [GPUI](https://github.com/zed-industries/gpui), so there is no web view in it.

Cairn is young: its layout still changes, and there may be no release yet.

## What it does

- **Sidebar:** local branches, remote branches, tags, stashes, worktrees and submodules. Double-click a branch to switch to it, or drag it onto another to merge or rebase.
- **Commit graph:** every branch's history in lanes, with the working tree as the top row. Search it by message, author or id, and compare any two commits or branches.
- **Staging:** by file, hunk or single line, beside the commit message.
- **Diffs:** unified or side by side, with syntax highlighting. They match what `git diff` shows. A changed picture is shown as it was and as it is.
- **Everyday git:** commit, branch, merge, rebase, cherry-pick, stash and tag. A merge or rebase that stops on a conflict is resolved right there, with both sides above and the result below, or in your `git mergetool`.
- **Interactive rebase:** reorder, reword, squash, edit and drop commits, with the outcome shown as you go.
- **History and blame:** a file's versions side by side with what changed, and blame that can go back to before a change.
- **Undo:** takes back the last commit, merge, rebase, reset, discard or deleted branch, including what you did in a terminal.
- **Pull requests:** every open one of your repositories on GitHub, Azure DevOps and Forgejo on one page, sorted by whose turn it is. Review them file by file with the keyboard, comment on lines, suggest changes, see only what is new since you last looked, and merge. Open your own from the branch you are on. Cairn signs in with the credential helper git already uses. With SSH remotes alone, it needs a token.
- **Remotes:** fetch, pull and push, with the credential helper and SSH keys git already uses, or a token for GitHub, Azure DevOps and Forgejo.

What you change in a terminal shows up in Cairn by itself, so the two work side by side.


## Speed is the goal

Every interaction has a [Budget](Git%20Client%20(GPUI%20+%20gix)%20Project%20Plan.md#performance-budgets): a time it must meet, on the Linux kernel's history where size matters. The table says which Budgets have been measured and which are still unproven. A feature that can't meet its Budget is cut or put off.

## Principles

- **No AI, no telemetry, no accounts.** Not now, and not as an option later. Cairn talks to your remotes and to nothing else, and asks them for pull requests only once you look at those.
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

These are all of them. The app lists them too, under Settings, and the command palette finds every command by its name.

<!-- A test compares this with the app's own list, and prints the table to paste here. -->

| | Windows and Linux | macOS |
| --- | --- | --- |
| **Cairn** | | |
| Command palette | `Ctrl+Shift+P` `Ctrl+K` | `Cmd+Shift+P` `Cmd+K` |
| Settings | `Ctrl+,` | `Cmd+,` |
| Keyboard shortcuts | `Ctrl+/` | `Cmd+/` |
| **File** | | |
| Open repository… | `Ctrl+O` | `Cmd+O` |
| Switch repository… | `Ctrl+R` | `Cmd+R` |
| Clone repository… | `Ctrl+Shift+O` | `Cmd+Shift+O` |
| Create repository… | `Ctrl+Shift+N` | `Cmd+Shift+N` |
| New tab | `Ctrl+T` | `Cmd+T` |
| Close tab | `Ctrl+W` | `Cmd+W` |
| Next tab | `Ctrl+Tab` | `Ctrl+Tab` |
| Previous tab | `Ctrl+Shift+Tab` | `Ctrl+Shift+Tab` |
| **View** | | |
| Show working tree | `Ctrl+0` | `Cmd+0` |
| Go to HEAD | `Ctrl+Shift+H` | `Cmd+Shift+H` |
| Find commit | `Ctrl+F` | `Cmd+F` |
| Filter branches and tags | `Ctrl+Alt+F` | `Cmd+Option+F` |
| Close diff | `Esc` | `Esc` |
| Go back | `Alt+Left` `Ctrl+[` | `Option+Left` `Cmd+[` |
| Go forward | `Alt+Right` `Ctrl+]` | `Option+Right` `Cmd+]` |
| File history | `Ctrl+Alt+H` | `Cmd+Option+H` |
| Blame | `Ctrl+Alt+B` | `Cmd+Option+B` |
| Toggle git log | `Ctrl+J` | `Cmd+J` |
| **Changes** | | |
| Undo | `Ctrl+Z` | `Cmd+Z` |
| Redo | `Ctrl+Shift+Z` | `Cmd+Shift+Z` |
| Recent actions… | `Ctrl+Shift+Y` | `Cmd+Shift+Y` |
| Write commit message | `Ctrl+Shift+M` | `Cmd+Shift+M` |
| Commit | `Ctrl+Enter` | `Cmd+Enter` |
| Stage all changes | `Ctrl+Shift+A` | `Cmd+Shift+A` |
| Stash changes… | `Ctrl+Shift+S` | `Cmd+Shift+S` |
| **Branch** | | |
| Create branch… | `Ctrl+B` | `Cmd+B` |
| Interactive rebase… | `Ctrl+Shift+I` | `Cmd+Shift+I` |
| **Remote** | | |
| Fetch | `Ctrl+Shift+F` | `Cmd+Shift+F` |
| Pull | `Ctrl+Shift+L` | `Cmd+Shift+L` |
| Push | `Ctrl+Shift+U` | `Cmd+Shift+U` |
| Pull requests | `Ctrl+Shift+R` | `Cmd+Shift+R` |
| Create pull request… | `Ctrl+Shift+E` | `Cmd+Shift+E` |
| **In a diff** | | |
| Next change | `N` `Ctrl+Down` | `N` `Cmd+Down` |
| Previous change | `P` `Ctrl+Up` | `P` `Cmd+Up` |
| Next line | `J` `Down` | `J` `Down` |
| Previous line | `K` `Up` | `K` `Up` |
| Select down | `Shift+J` `Shift+Down` | `Shift+J` `Shift+Down` |
| Select up | `Shift+K` `Shift+Up` | `Shift+K` `Shift+Up` |
| Select this line | `Space` | `Space` |
| Stage or unstage | `Enter` | `Enter` |
| Stage lines or hunk | `S` | `S` |
| Unstage lines or hunk | `U` | `U` |
| Discard lines or hunk | `Backspace` `Delete` | `Backspace` `Delete` |
| Copy | `Ctrl+C` | `Cmd+C` |
| Select all | `Ctrl+A` | `Cmd+A` |
| Page down | `Page Down` | `Page Down` |
| Page up | `Page Up` | `Page Up` |
| First line | `Home` `G` | `Home` `G` |
| Last line | `End` `Shift+G` | `End` `Shift+G` |
| Scroll left | `Left` | `Left` |
| Scroll right | `Right` | `Right` |
| More context | `=` `+` | `=` `+` |
| Less context | `-` | `-` |
| Side by side | `V` | `V` |
| Ignore whitespace changes | `W` | `W` |
| Wrap long lines | `Z` `Alt+Z` | `Z` `Option+Z` |
| Open in editor | `E` | `E` |
| File history | `H` | `H` |
| Blame | `B` | `B` |
| **In a diff under review** | | |
| Comment on the line, or the selected ones | `C` | `C` |
| Next thread | `T` | `T` |
| Previous thread | `Shift+T` | `Shift+T` |
| Reply to the thread | `Enter` | `Enter` |
| Resolve or reopen the thread | `X` | `X` |
| **In an interactive rebase** | | |
| Pick: keep as it is | `P` | `P` |
| Reword | `R` | `R` |
| Edit: stop at it | `E` | `E` |
| Squash into the one below | `S` | `S` |
| Fixup: squash, without its message | `F` | `F` |
| Drop | `D` `Delete` `Backspace` | `D` `Delete` `Backspace` |
| Next action | `Space` | `Space` |
| Write the message | `Enter` `F2` | `Enter` `F2` |
| Move up | `Alt+Up` | `Option+Up` |
| Move down | `Alt+Down` | `Option+Down` |
| Previous commit | `Up` `K` | `Up` `K` |
| Next commit | `Down` `J` | `Down` `J` |
| Select up | `Shift+Up` `Shift+K` | `Shift+Up` `Shift+K` |
| Select down | `Shift+Down` `Shift+J` | `Shift+Down` `Shift+J` |
| Select all | `Ctrl+A` | `Cmd+A` |
| Page up | `Page Up` | `Page Up` |
| Page down | `Page Down` | `Page Down` |
| First | `Home` | `Home` |
| Last | `End` | `End` |
| Undo | `Ctrl+Z` | `Cmd+Z` |
| Redo | `Ctrl+Shift+Z` `Ctrl+Y` | `Cmd+Shift+Z` `Cmd+Y` |
| Start the rebase | `Ctrl+Enter` | `Cmd+Enter` |
| Cancel | `Esc` | `Esc` |
| **In a file's blame** | | |
| Show the line's commit | `Enter` `Space` | `Enter` `Space` |
| Blame before this change | `B` | `B` |
| Back to the later version | `Backspace` | `Backspace` |
| Next lines of the same commit | `N` `Ctrl+Down` | `N` `Cmd+Down` |
| Previous lines of the same commit | `P` `Ctrl+Up` | `P` `Cmd+Up` |
| File history | `H` | `H` |
| Ignore whitespace changes | `W` | `W` |
| **In a pull request's review** | | |
| Mark as viewed, and on to the next | `Space` | `Space` |
| Mark as not viewed | `Shift+Space` | `Shift+Space` |
| Next file | `]` | `]` |
| Previous file | `[` | `[` |
| Down the list of files | `J` `Down` | `J` `Down` |
| Up the list of files | `K` `Up` | `K` `Up` |
| Read the file | `Enter` | `Enter` |
| Overview | `O` | `O` |
| Only what is new since your last look | `L` | `L` |
| Finish the review | `R` | `R` |
| **While resolving a conflict** | | |
| Take the left side | `1` `Alt+1` | `1` `Option+1` |
| Take the right side | `2` `Alt+2` | `2` `Option+2` |
| Take both sides | `3` `Alt+3` | `3` `Option+3` |
| Take neither side | `0` `Alt+0` | `0` `Option+0` |
| Back to unresolved | `Backspace` `Delete` | `Backspace` `Delete` |
| Show the base | `B` `Alt+B` | `B` `Option+B` |
| Next conflict | `N` `Ctrl+Down` `Alt+Down` `F7` | `N` `Cmd+Down` `Option+Down` `F7` |
| Previous conflict | `P` `Ctrl+Up` `Alt+Up` `Shift+F7` | `P` `Cmd+Up` `Option+Up` `Shift+F7` |
| Next line | `J` `Down` | `J` `Down` |
| Previous line | `K` `Up` | `K` `Up` |
| Left side | `H` `Left` | `H` `Left` |
| Right side | `L` `Right` | `L` `Right` |
| Take this line | `Space` | `Space` |
| Copy the line | `Ctrl+C` | `Cmd+C` |
| Page down | `Page Down` | `Page Down` |
| Page up | `Page Up` | `Page Up` |
| Edit the result | `Enter` `E` | `Enter` `E` |
| Undo | `Ctrl+Z` `U` | `Cmd+Z` `U` |
| Redo | `Ctrl+Shift+Z` `Ctrl+Y` | `Cmd+Shift+Z` `Cmd+Y` |
| Save without resolving | `Ctrl+S` | `Cmd+S` |
| Mark as resolved | `Ctrl+Enter` | `Cmd+Enter` |
| **In the sidebar** | | |
| Switch to the branch | `Enter` | `Enter` |
| Rename | `F2` | `F2` |
| Delete | `Delete` | `Delete` |
| Select several | `Shift+Up` `Shift+Down` | `Shift+Up` `Shift+Down` |
| Filter | `/` | `/` |
| **In the graph** | | |
| Open the commit's menu | `Enter` | `Enter` |
| **In a list of changed files** | | |
| Stage or unstage | `Enter` `Space` | `Enter` `Space` |
| Select several | `Shift+Up` `Shift+Down` | `Shift+Up` `Shift+Down` |
| Select all | `Ctrl+A` | `Cmd+A` |

## Contributing

Start with [PRODUCT.md](PRODUCT.md) for what Cairn is and isn't, [CONTEXT.md](CONTEXT.md) for the words the code uses, and [docs/adr](docs/adr) for the decisions behind it. [CODING_STANDARDS.md](CODING_STANDARDS.md) has the review rules and how tests are written. Bugs and ideas go in [Issues](https://github.com/skolldev/cairn/issues).

```bash
scripts/install-hooks.sh      # fmt and clippy before each commit
scripts/fixtures.sh small     # a small repository to try things on
cargo run -p cairn-app -- ~/cairn-fixtures/ripgrep
cargo test-all
```

`RUST_LOG=info,cairn_repo=debug` logs each Read Job and when its Snapshot is shown. `scripts/budget.sh run` measures the Budgets on the real binary, by the rules in [docs/budget-harness.md](docs/budget-harness.md).

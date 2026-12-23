# Installing Cairn

Cairn runs the git you already have, version 2.37 or newer. On Windows that's [Git for Windows](https://git-scm.com/download/win). On macOS, a git from Homebrew or the Xcode Command Line Tools (`xcode-select --install`) will do.

Get Cairn from the [releases page](https://github.com/skolldev/cairn/releases). It never looks for updates by itself: to update, close Cairn and install the newer version over the old one.

## Windows

Cairn needs 64-bit Windows 10 version 1903 or newer.

- **Installer** (`…-setup.exe`): installs for you alone, in `%LOCALAPPDATA%\Programs\Cairn`, without administrator rights. It can also add **Open in Cairn** to the menu of folders, and put `cairn` on your PATH. Both are off unless you tick them. Uninstall it from Windows Settings, under Apps.
- **Portable** (`….zip`): unpack it anywhere and run `cairn.exe`. Keep the files together, because Cairn runs the other programs in that folder.

The packages aren't signed, so SmartScreen says "Windows protected your PC". [Check the download](#checking-a-download), then choose **More info** and **Run anyway**.

## macOS

Cairn needs macOS 12 or newer, on Apple Silicon or Intel. Open the disk image and drag Cairn to Applications.

The app isn't notarised by Apple, so macOS won't open it the first time. [Check the download](#checking-a-download), then:

1. Open Cairn, and close the message that says it can't be opened.
2. Open System Settings, then **Privacy & Security**, and scroll down to the line about Cairn.
3. Choose **Open Anyway**, and confirm.

On macOS 14 and older, Control-clicking the app and choosing **Open** works too. Or do it in a terminal:

```bash
xattr -dr com.apple.quarantine /Applications/Cairn.app
```

You do this again after each update. To uninstall Cairn, move it to the Trash.

## Checking a download

Each release has a `SHA256SUMS` file. Compare its line for your package with what your own machine says:

```powershell
Get-FileHash .\Cairn-0.1.0-windows-x64-setup.exe
```

```bash
shasum -a 256 Cairn-0.1.0-macos-universal.dmg
```

This shows that the file arrived as it was published. It doesn't prove who built it, as a signature would.

## Opening a repository from a terminal

`cairn <path>` opens Cairn on that repository. On Windows, tick the installer's PATH option, and open a new terminal afterwards.

On macOS, add an alias to `~/.zshrc`. A symlink isn't enough, because Cairn looks for its helper programs beside the path it was started from:

```bash
alias cairn=/Applications/Cairn.app/Contents/MacOS/cairn
```

## If something goes wrong

Start Cairn from a terminal with `RUST_LOG` set, and it logs what it does there:

```powershell
$env:RUST_LOG = 'info'; & "$env:LOCALAPPDATA\Programs\Cairn\cairn.exe" .
```

```bash
RUST_LOG=info /Applications/Cairn.app/Contents/MacOS/cairn .
```

On Windows, pressing Ctrl+C in that terminal, or closing it, then ends Cairn as well.

## What Cairn keeps on your machine

Its own files, such as the list of recent repositories, are in `%APPDATA%\Cairn` on Windows and `~/Library/Application Support/Cairn` on macOS. Uninstalling leaves them there. Delete the folder to be rid of them.

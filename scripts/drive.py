#!/usr/bin/env python3
"""Uses a debug build of Cairn from a script and takes pictures of its window.

    scripts/drive.py [--exe target/debug/cairn.exe] [--out DIR] [--size 1280x800] [--theme dark|light] [REPO] <<'END'
    shot start
    click 600 200
    wait 300
    shot selected
    END

Each line is a command of crates/app/src/drive.rs, or `wait MS`, `shot NAME`, which writes
DIR/NAME.png in the same logical pixels the commands use, or `full NAME`, in physical pixels.
`click` goes straight to GPUI. `mouse X Y` clicks through the window's Windows messages, without
moving the pointer, and fails where Windows would keep the press to itself, as on a title bar.
The window opens without taking focus. Cairn's settings and recent list go to a throwaway
directory, so a run never touches the user's own. Its log ends up in DIR/cairn.log.

Except on Windows, Cairn draws the pictures itself, in physical pixels, and its window may stay
covered. That takes a build with `--features pictures`. `mouse` works on Windows only.
"""

import argparse
import ctypes
import os
import pathlib
import queue
import subprocess
import sys
import tempfile
import threading
import time

HERE = pathlib.Path(__file__).resolve().parent
WINDOWS = os.name == "nt"


def mouse(pid, x, y):
    """Clicks as Windows does: it asks the window what is there, and only then sends the click."""
    user32 = ctypes.WinDLL("user32")
    handle, message = ctypes.c_void_p, ctypes.c_uint
    user32.SetThreadDpiAwarenessContext.argtypes = [handle]
    user32.SetThreadDpiAwarenessContext(-4)
    user32.SendMessageW.argtypes = [handle, message, ctypes.c_size_t, ctypes.c_ssize_t]
    user32.SendMessageW.restype = ctypes.c_ssize_t
    user32.GetDpiForWindow.argtypes = [handle]
    windows = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_ssize_t)
    def look(window, _):
        owner = ctypes.c_ulong()
        user32.GetWindowThreadProcessId(handle(window), ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(handle(window)):
            windows.append(window)
        return True

    user32.EnumWindows(look, 0)
    window = windows[0]
    scale = user32.GetDpiForWindow(window) / 96
    spot = (ctypes.c_long * 2)(round(x * scale), round(y * scale))
    client = (spot[1] << 16) | (spot[0] & 0xFFFF)
    user32.ClientToScreen(handle(window), spot)
    screen = ((spot[1] & 0xFFFF) << 16) | (spot[0] & 0xFFFF)
    user32.SendMessageW(window, 0x0200, 0, client)  # WM_MOUSEMOVE
    part = user32.SendMessageW(window, 0x0084, 0, screen)  # WM_NCHITTEST
    if part != 1:  # HTCLIENT
        raise SystemExit(f"mouse {x:g} {y:g}: Windows keeps the press (hit test {part}, 2 is the title bar)")
    user32.SendMessageW(window, 0x0201, 1, client)  # WM_LBUTTONDOWN
    user32.SendMessageW(window, 0x0202, 0, client)  # WM_LBUTTONUP


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("repo", nargs="?")
    parser.add_argument("--exe", default=str(HERE.parent / "target/debug" / ("cairn.exe" if WINDOWS else "cairn")))
    parser.add_argument("--out", default=".")
    parser.add_argument("--size", default="1280x800")
    parser.add_argument("--theme", choices=["dark", "light"])
    args = parser.parse_args()
    out = pathlib.Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    commands = [line.strip() for line in sys.stdin if line.strip() and not line.startswith("#")]

    with tempfile.TemporaryDirectory(prefix="cairn-drive-") as home, open(out / "cairn.log", "w", encoding="utf-8") as log:
        env = dict(os.environ, CAIRN_DRIVE="1", APPDATA=home, LOCALAPPDATA=home, XDG_DATA_HOME=home)
        data = pathlib.Path(home)
        if sys.platform == "darwin":
            env["HOME"] = home
            data = data / "Library/Application Support"
        if args.theme:
            settings = data / "Cairn" / "settings.toml"
            settings.parent.mkdir(parents=True)
            settings.write_text(f'theme = "{args.theme}"\n', encoding="utf-8")
        cairn = subprocess.Popen(
            [args.exe] + ([args.repo] if args.repo else []),
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, env=env, text=True, encoding="utf-8",
        )
        answers = queue.Queue()

        def listen():
            for line in cairn.stdout:
                if line.startswith("drive: "):
                    answers.put(line)
                else:
                    log.write(line)
            answers.put(None)

        listener = threading.Thread(target=listen, daemon=True)
        listener.start()

        def send(line):
            cairn.stdin.write(line + "\n")
            cairn.stdin.flush()
            if answers.get(timeout=10) is None:
                raise SystemExit(f"cairn exited at `{line}`: see {out / 'cairn.log'}")

        try:
            send("size " + args.size.replace("x", " "))
            time.sleep(2)
            for line in commands:
                name, _, rest = line.partition(" ")
                if name == "wait":
                    time.sleep(float(rest) / 1000)
                elif name == "mouse" and WINDOWS:
                    mouse(cairn.pid, *map(float, rest.split()))
                elif name in ("shot", "full"):
                    time.sleep(0.25)
                    file = out / f"{rest}.png"
                    if not WINDOWS:
                        file.unlink(missing_ok=True)
                        send(f"picture {file}")
                        if not file.exists():
                            raise SystemExit(f"no picture: build with `--features pictures`, or see {out / 'cairn.log'}")
                        print(file)
                        continue
                    subprocess.run(
                        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(HERE / "window-shot.ps1"),
                         "-ProcessId", str(cairn.pid), "-Out", str(file)] + (["-Full"] if name == "full" else []),
                        check=True, stdout=subprocess.DEVNULL,
                    )
                    print(file)
                else:
                    send(line)
            cairn.stdin.close()
            cairn.wait(timeout=10)
        finally:
            if cairn.poll() is None:
                cairn.kill()
                cairn.wait()
            listener.join(timeout=5)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Uses a debug build of Cairn from a script and takes pictures of its window (Windows only).

    scripts/drive.py [--exe target/debug/cairn.exe] [--out DIR] [--size 1280x800] [--theme dark|light] [REPO] <<'END'
    shot start
    click 600 200
    wait 300
    shot selected
    END

Each line is a command of crates/app/src/drive.rs, or `wait MS`, `shot NAME`, which writes
DIR/NAME.png in the same logical pixels the commands use, or `full NAME`, in physical pixels.
The window opens without taking focus. Cairn's settings and recent list go to a throwaway
directory, so a run never touches the user's own. Its log ends up in DIR/cairn.log.
"""

import argparse
import os
import pathlib
import queue
import subprocess
import sys
import tempfile
import threading
import time

HERE = pathlib.Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("repo", nargs="?")
    parser.add_argument("--exe", default=str(HERE.parent / "target/debug/cairn.exe"))
    parser.add_argument("--out", default=".")
    parser.add_argument("--size", default="1280x800")
    parser.add_argument("--theme", choices=["dark", "light"])
    args = parser.parse_args()
    out = pathlib.Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    commands = [line.strip() for line in sys.stdin if line.strip() and not line.startswith("#")]

    with tempfile.TemporaryDirectory(prefix="cairn-drive-") as home, open(out / "cairn.log", "w", encoding="utf-8") as log:
        env = dict(os.environ, CAIRN_DRIVE="1", APPDATA=home, LOCALAPPDATA=home)
        if args.theme:
            settings = pathlib.Path(home) / "Cairn" / "settings.toml"
            settings.parent.mkdir()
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
                elif name in ("shot", "full"):
                    time.sleep(0.25)
                    file = out / f"{rest}.png"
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

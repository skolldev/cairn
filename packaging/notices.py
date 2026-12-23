#!/usr/bin/env python3
"""Writes the licences of every crate that ends up in the packages, which those licences ask for.

    packaging/notices.py <output file> <target triple>...

Fails on a crate with no licence, or with one Cairn can't ship under without the owner deciding so.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

LICENCE_FILE = re.compile(r"(licen[cs]e|copying|notice|copyright|unlicense)", re.IGNORECASE)
# Licences that ask for no more than their own text, or for the source of the crate itself, which
# the notice links to. An expression passes if one of its OR branches needs only these.
ACCEPTED = {
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause",
    "BSL-1.0", "CC0-1.0", "ISC", "MIT", "MIT-0", "MPL-2.0", "Unicode-3.0", "Unlicense", "Zlib",
}  # fmt: skip


def accepted(expression: str) -> bool:
    expression = expression.replace("/", " OR ")
    # `(A OR B) AND C`: every AND part must have an acceptable branch. No crate nests deeper.
    parts = re.split(r"\s+AND\s+(?![^(]*\))", expression)
    return all(
        any(branch.strip() in ACCEPTED for branch in re.split(r"\s+OR\s+", part.strip(" ()")))
        for part in parts
    )


def shipped(target: str) -> dict[str, dict]:
    """The crates linked into cairn-app and cairn-write's programs on one target."""
    out = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    metadata = json.loads(out)
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    members = {packages[member]["name"]: member for member in metadata["workspace_members"]}
    queue = [members["cairn-app"], members["cairn-write"]]
    seen = set()
    while queue:
        node = queue.pop()
        if node in seen:
            continue
        seen.add(node)
        for dep in nodes[node]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                queue.append(dep["pkg"])
    return {id: packages[id] for id in seen if packages[id]["source"]}


def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__, file=sys.stderr)
        return 2
    crates: dict[str, dict] = {}
    for target in sys.argv[2:]:
        crates |= shipped(target)

    refused = [
        f"{crate['name']} {crate['version']}: {crate['license']}"
        for crate in crates.values()
        if not crate["license"] or not accepted(crate["license"])
    ]
    if refused:
        print("error: check these licences before shipping:", *refused, sep="\n  ", file=sys.stderr)
        return 1

    # Hundreds of crates share a few texts, so each text appears once, under the crates it covers.
    texts: dict[str, list[str]] = {}
    summary = []
    for crate in sorted(crates.values(), key=lambda crate: (crate["name"], crate["version"])):
        name = f"{crate['name']} {crate['version']}"
        source = crate["repository"] or f"https://crates.io/crates/{crate['name']}"
        summary.append(f"{name}  ({crate['license']})  {source}")
        for file in sorted(Path(crate["manifest_path"]).parent.iterdir()):
            if file.is_file() and LICENCE_FILE.search(file.name):
                text = file.read_text(encoding="utf-8", errors="replace").strip()
                texts.setdefault(text.replace("\r\n", "\n"), []).append(name)

    with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as out:
        out.write("Cairn is built from these open source crates. Their licences follow the list.\n\n")
        out.write("\n".join(summary) + "\n")
        for text, names in texts.items():
            covered = ", ".join(dict.fromkeys(names))
            out.write(f"\n{'=' * 80}\n{covered}\n{'-' * 80}\n{text}\n")
    print(f"{len(crates)} crates, {len(texts)} licence texts: {sys.argv[1]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

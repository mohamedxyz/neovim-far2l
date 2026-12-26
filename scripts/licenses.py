#!/usr/bin/env python3
"""Print the licence texts of every crate linked into nfar for a target."""

import json
import pathlib
import subprocess
import sys

meta = json.loads(
    subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", sys.argv[1]]
    )
)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# Follow normal dependencies only: dev and build crates are not shipped.
todo = [i for i, p in packages.items() if p["name"] == "nfar"]
seen = set()
while todo:
    node = todo.pop()
    if node not in seen:
        seen.add(node)
        todo += [
            d["pkg"]
            for d in nodes[node]["deps"]
            if any(k["kind"] is None for k in d["dep_kinds"])
        ]

print("nfar includes the following open source crates.")
for p in sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"])):
    if p["source"] is None:
        continue
    print(f"\n{'=' * 72}\n{p['name']} {p['version']} ({p['license'] or 'see below'})")
    print(p["repository"] or "")
    folder = pathlib.Path(p["manifest_path"]).parent
    for f in sorted(folder.iterdir()):
        if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
            print(f"\n--- {f.name}\n{f.read_text(errors='replace').strip()}")

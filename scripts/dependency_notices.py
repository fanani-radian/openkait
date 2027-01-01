"""Collect the licenses and notices shipped with the Windows dependency graph."""

import json
from pathlib import Path
import subprocess

metadata = json.loads(
    subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1",
         "--filter-platform", "x86_64-pc-windows-msvc"],
        text=True,
        encoding="utf-8",
    )
)
packages = {package["id"]: package for package in metadata["packages"]}
nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
root = metadata["resolve"]["root"]
pending = [root]
visited = set()
while pending:
    package_id = pending.pop()
    if package_id in visited:
        continue
    visited.add(package_id)
    pending.extend(
        dep["pkg"] for dep in nodes[package_id]["deps"]
        if any(kind["kind"] != "dev" for kind in dep["dep_kinds"])
    )

notices = []
dependencies = sorted(
    (packages[package_id] for package_id in visited - {root}),
    key=lambda package: (package["name"], package["version"]),
)
for package in dependencies:
    directory = Path(package["manifest_path"]).parent
    name = f'{package["name"]} {package["version"]}'
    notices.append(f'=== {name} | {package["license"] or "See license text"} ===')
    files = {
        path for path in directory.iterdir()
        if path.is_file() and path.name.upper().startswith(
            ("LICENSE", "LICENCE", "NOTICE", "COPYING", "COPYRIGHT", "UNLICENSE")
        )
    }
    if package["license_file"]:
        files.add(directory / package["license_file"])
    for path in sorted(files):
        notices.extend([f"--- {path.name} ---", path.read_text(encoding="utf-8", errors="replace")])
    if not files and not package["license"]:
        raise SystemExit(f"No license information found for {name}")

Path("THIRD_PARTY_NOTICES.txt").write_text("\n\n".join(notices) + "\n", encoding="utf-8")

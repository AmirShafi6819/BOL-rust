#!/usr/bin/env python3
"""Enforce BOL-rust crate dependency layering using `cargo metadata`."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LAYERS_FILE = ROOT / "tools" / "layers.json"


def main() -> int:
    if not (ROOT / "Cargo.toml").exists():
        print("check_layers: no Cargo.toml yet, skipping.")
        return 0

    spec = json.loads(LAYERS_FILE.read_text(encoding="utf-8"))["crates"]
    proc = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    meta = json.loads(proc.stdout)

    errors: list[str] = []
    workspace_names = {pkg["name"] for pkg in meta["packages"]}

    for pkg in meta["packages"]:
        name = pkg["name"]
        if name not in spec:
            errors.append(f"Unregistered workspace crate '{name}' (add to tools/layers.json).")
            continue
        allowed = set(spec[name]["allowed_deps"])
        my_layer = spec[name]["layer"]
        for dep in pkg["dependencies"]:
            dep_name = dep["name"]
            if dep_name not in workspace_names:
                continue
            if dep_name == name:
                # Self dev-dependency only toggles a crate's own test-support feature.
                continue
            if dep_name not in allowed:
                errors.append(
                    f"Forbidden workspace dep: '{name}' (L{my_layer}) -> '{dep_name}' "
                    f"(allowed: {sorted(allowed)})"
                )
            elif dep_name in spec and spec[dep_name]["layer"] >= my_layer:
                errors.append(
                    f"Layer violation: '{name}' (L{my_layer}) -> '{dep_name}' "
                    f"(L{spec[dep_name]['layer']})"
                )

    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1

    print(f"check_layers: OK ({len(meta['packages'])} workspace crates verified).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

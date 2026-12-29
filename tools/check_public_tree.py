#!/usr/bin/env python3
"""Clean-room guard: reject proprietary assets, binaries, captures, and secrets in Git."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

FORBIDDEN_EXTS = {
    ".mcpack",
    ".mcworld",
    ".mcaddon",
    ".mctemplate",
    ".apk",
    ".appx",
    ".msix",
    ".exe",
    ".dll",
    ".so",
    ".dylib",
    ".pcap",
    ".pcapng",
    ".pem",
    ".key",
    ".ttf",
    ".otf",
    ".ogg",
    ".wav",
}

FORBIDDEN_PREFIXES = (
    "assets/proprietary/",
    "runtime/",
    "worlds/",
    "captures/",
)

FORBIDDEN_FILENAMES = {
    ".env",
    "mojangles.ttf",
    "terrain_texture.json",
    "flipbook_textures.json",
}


def main() -> int:
    proc = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    errors: list[str] = []
    for raw in proc.stdout.split("\0"):
        path = raw.strip()
        if not path:
            continue
        low = path.lower()
        name = Path(low).name
        ext = Path(low).suffix
        if any(low.startswith(prefix) for prefix in FORBIDDEN_PREFIXES):
            errors.append(f"Forbidden directory tracked: {path}")
        elif name in FORBIDDEN_FILENAMES or name.startswith(".env.") or ext in FORBIDDEN_EXTS:
            errors.append(f"Forbidden file type/name tracked: {path}")

    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1

    print("check_public_tree: OK (no forbidden assets, binaries, or secret files tracked).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

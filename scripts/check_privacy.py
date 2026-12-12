#!/usr/bin/env python3
"""Refuse committed text that names a private project.

The deny list holds only SHA-256 hashes. The scan lowercases each committed
text file's path and content, splits them into tokens and compares each
token's hash with the list. A finding reports the file path only, never the
matched token.
"""

from __future__ import annotations

import hashlib
import re
import subprocess
import sys
from pathlib import Path

TOKEN = re.compile(r"[a-z0-9_-]+")

# SHA-256 of each denied lowercase token.
DENIED = {
    "33d89cf8e383cded9772cdeaf8bd9862fd5257d7059e5e4f298d4200e1ff31d4",
    "024493f6dc16066d4a4b6f0977ae66f0c47c8bb2e4c812e0fb3effba442eabf4",
    "1f789f5c883f82cd8b3154606d0de18a5b2281379320fd80f544fdf4a8d525b5",
    "67345b7d76c156df5cf1202d42a8f75689a7eccfa95902801b8f867fe0f288d8",
    "837e2c4dee58b61b86f3bd2c1713067862319e7acdb6751543dd3597bf04d639",
    "cab7e7dd095cc8418ae4a85ddc3853c15495e5b49f34a1a2b8a14557d585a9f7",
    "143b67c0563a649e1db0d3d1bb372d048c856f49ba0f4435319301aea6396fed",
}


def has_denied_token(text: str) -> bool:
    """True when a token, or a [-_] part of one, hashes to a denied value."""
    for token in TOKEN.findall(text.lower()):
        for candidate in (token, *re.split(r"[-_]", token)):
            if (
                candidate
                and hashlib.sha256(candidate.encode("utf-8")).hexdigest() in DENIED
            ):
                return True
    return False


def committed_files(root: Path) -> list[Path]:
    """Paths the index tracks, relative to the repository root."""
    result = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z"],
        check=True,
        capture_output=True,
    )
    return [
        Path(raw.decode("utf-8", "surrogateescape"))
        for raw in result.stdout.split(b"\0")
        if raw
    ]


def scan(root: Path) -> list[Path]:
    """Committed paths whose path or text content names a private project."""
    found: list[Path] = []
    for relative in committed_files(root):
        if has_denied_token(relative.as_posix()):
            found.append(relative)
            continue
        try:
            data = (root / relative).read_bytes()
        except OSError:
            continue
        if b"\0" in data:
            continue
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError:
            continue
        if has_denied_token(text):
            found.append(relative)
    return found


def main() -> int:
    root = Path(__file__).resolve().parents[1]
    found = scan(root)
    for path in found:
        print(f"a private project name is in a committed file: {path}", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    raise SystemExit(main())

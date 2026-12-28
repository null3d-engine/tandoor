#!/usr/bin/env python3
"""Refuse a release whose commit, tag, changelog, pages or crates are not ready.

  python3 scripts/check_release.py --tag v0.1.0   # refuse to release this tag
  python3 scripts/check_release.py --report       # list what is open, exit 0
  python3 scripts/check_release.py --self-test

A version on crates.io cannot be replaced, so the release workflow runs this
check on the tagged commit before it publishes. The checkout must hold the
history of origin/main, because a release comes from main only. The check needs
git and Python's standard library.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NOTICES = "THIRD-PARTY-NOTICES.md"
LICENCES = ("LICENSE-APACHE", "LICENSE-MIT")
OPEN_MARK = re.compile(r"\bTBD\b")
# The build output repeats the pages that it is made from.
GENERATED = "docs/.vitepress"


def workspace_version(root: Path) -> str:
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    return manifest["workspace"]["package"]["version"]


def tag_faults(root: Path, tag: str) -> list[str]:
    version = workspace_version(root)
    if tag != f"v{version}":
        return [f"the tag {tag} is not v{version}, the workspace version"]
    return []


def history_faults(root: Path) -> list[str]:
    """The released commit must be part of main."""
    result = subprocess.run(
        ["git", "merge-base", "--is-ancestor", "HEAD", "refs/remotes/origin/main"],
        cwd=root,
        check=False,
        capture_output=True,
    )
    if result.returncode == 0:
        return []
    if result.returncode == 1:
        return ["the commit is not on origin/main"]
    return ["cannot compare the commit with origin/main"]


def changelog_faults(root: Path) -> list[str]:
    """The changelog must date the version that the workspace holds."""
    version = workspace_version(root)
    text = (root / "CHANGELOG.md").read_text(encoding="utf-8")
    dated = re.compile(
        rf"^## \[{re.escape(version)}\] - \d{{4}}-\d{{2}}-\d{{2}}$", re.MULTILINE
    )
    if dated.search(text):
        return []
    return [f"CHANGELOG.md has no dated entry for {version}"]


def public_pages(root: Path) -> list[Path]:
    """The pages that a release puts in front of a reader."""
    pages = [root / "README.md", root / "CHANGELOG.md"]
    pages += sorted(
        page
        for page in (root / "docs").rglob("*.md")
        if not page.relative_to(root).as_posix().startswith(GENERATED)
    )
    return pages


def open_marks(root: Path) -> list[str]:
    """Every line of a public page that waits for a value."""
    faults: list[str] = []
    for page in public_pages(root):
        lines = page.read_text(encoding="utf-8").splitlines()
        for number, line in enumerate(lines, start=1):
            if OPEN_MARK.search(line):
                name = page.relative_to(root).as_posix()
                faults.append(f"{name}:{number} is open: {line.strip()[:80]}")
    return faults


def crate_faults(root: Path) -> list[str]:
    """Each published crate carries its licences, and the notices that name it."""
    notices = (root / NOTICES).read_text(encoding="utf-8")
    faults: list[str] = []
    for manifest in sorted((root / "crates").glob("*/Cargo.toml")):
        package = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        if package.get("publish") is False:
            continue
        folder = manifest.parent.relative_to(root).as_posix()
        needed = list(LICENCES)
        if f"{folder}/" in notices:
            needed.append(NOTICES)
        for name in needed:
            copy = root / folder / name
            if not copy.is_file() or copy.read_bytes() != (root / name).read_bytes():
                faults.append(f"{folder} does not carry {name}")
    return faults


def release_faults(root: Path, tag: str | None) -> list[str]:
    faults = [] if tag is None else tag_faults(root, tag)
    return [
        *faults,
        *history_faults(root),
        *changelog_faults(root),
        *open_marks(root),
        *crate_faults(root),
    ]


def git(root: Path, *args: str) -> None:
    """Run git in a test repository with an identity of its own."""
    subprocess.run(
        [
            "git",
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            *args,
        ],
        cwd=root,
        check=True,
        capture_output=True,
    )


def write_ready_tree(root: Path) -> None:
    files = {
        "Cargo.toml": '[workspace.package]\nversion = "1.2.3"\n',
        "CHANGELOG.md": "# Changelog\n\n## [1.2.3] - 2030-01-02\n",
        "README.md": "# Baker\n",
        "docs/page.md": "# Page\n",
        "docs/.vitepress/dist/page.md": "TBD\n",
        "LICENSE-APACHE": "apache\n",
        "LICENSE-MIT": "mit\n",
        NOTICES: "| `crates/core/src/a.rs` | a source |\n",
        "crates/core/Cargo.toml": '[package]\nname = "core"\n',
        "crates/core/LICENSE-APACHE": "apache\n",
        "crates/core/LICENSE-MIT": "mit\n",
        f"crates/core/{NOTICES}": "| `crates/core/src/a.rs` | a source |\n",
        "crates/cli/Cargo.toml": '[package]\nname = "cli"\n',
        "crates/cli/LICENSE-APACHE": "apache\n",
        "crates/cli/LICENSE-MIT": "mit\n",
        "crates/tool/Cargo.toml": '[package]\nname = "tool"\npublish = false\n',
    }
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")


def self_test() -> None:
    """A ready tree passes, and each single fault is refused by name."""
    broken = {
        "CHANGELOG.md": ("## [1.2.3] - later\n", "no dated entry for 1.2.3"),
        "README.md": ("| Time | TBD |\n", "README.md:1 is open"),
        "docs/page.md": ("# Page\n\n<!-- TBD(assets) -->\n", "docs/page.md:3 is open"),
        f"crates/core/{NOTICES}": (None, f"crates/core does not carry {NOTICES}"),
        "crates/cli/LICENSE-MIT": ("old\n", "crates/cli does not carry LICENSE-MIT"),
    }
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        write_ready_tree(root)
        git(root, "init", "-q")
        git(root, "add", "-A")
        git(root, "commit", "-q", "-m", "ready")
        faults = release_faults(root, "v1.2.3")
        assert faults == ["cannot compare the commit with origin/main"], faults
        git(root, "update-ref", "refs/remotes/origin/main", "HEAD")
        assert release_faults(root, "v1.2.3") == []
        git(root, "checkout", "-q", "-b", "side")
        git(root, "commit", "-q", "--allow-empty", "-m", "side work")
        faults = release_faults(root, "v1.2.3")
        assert faults == ["the commit is not on origin/main"], faults
        # main moves on, and the released commit stays in its history.
        git(root, "update-ref", "refs/remotes/origin/main", "HEAD")
        git(root, "checkout", "-q", "HEAD~1")
        assert release_faults(root, "v1.2.3") == []
        assert release_faults(root, "v1.2.4") == [
            "the tag v1.2.4 is not v1.2.3, the workspace version"
        ]
        for name, (text, message) in broken.items():
            write_ready_tree(root)
            if text is None:
                (root / name).unlink()
            else:
                (root / name).write_text(text, encoding="utf-8")
            faults = release_faults(root, "v1.2.3")
            assert len(faults) == 1 and message in faults[0], (name, faults)
    print("check_release self-test passed")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--tag", help="the tag to release, such as v0.1.0")
    mode.add_argument("--report", action="store_true", help="list what is open")
    mode.add_argument("--self-test", action="store_true", help="prove the checks")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    faults = release_faults(ROOT, args.tag)
    for fault in faults:
        print(f"{'open' if args.report else 'error'}: {fault}")
    if not faults:
        print("the release text is ready")
    return 0 if args.report or not faults else 1


if __name__ == "__main__":
    sys.exit(main())

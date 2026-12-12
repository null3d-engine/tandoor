"""Place the project's brand images where the two websites can serve them.

The design source lives in the repository's assets folder, where the README
reads it. The documentation site and the demo site serve byte-identical copies
from their own static paths.
"""

from __future__ import annotations

import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "assets" / "logo"
DOCS_BRAND = ROOT / "docs" / "images" / "brand"
SITE_BRAND = ROOT / "site" / "public" / "brand"
IMAGES = (
    ("tandoor-mark.svg", (DOCS_BRAND, SITE_BRAND)),
    ("tandoor-favicon.svg", (DOCS_BRAND, SITE_BRAND)),
)


def main() -> None:
    for name, folders in IMAGES:
        source = SOURCE / name
        if not source.is_file():
            raise SystemExit(f"missing brand source: {source}")
        for folder in folders:
            folder.mkdir(parents=True, exist_ok=True)
            target = folder / name
            shutil.copyfile(source, target)
            print(target.relative_to(ROOT))


if __name__ == "__main__":
    main()

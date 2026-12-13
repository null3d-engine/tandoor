#!/usr/bin/env python3
"""Check the built documentation site and its image manifest.

The check enforces the rules in decision record D-0010:

* every image under ``docs/images`` exists, is registered in ``shots.json`` and
  carries alt text, a caption, a licence and a content hash;
* each image is WebP, AVIF or a scripted SVG, at most 1600 pixels wide and
  within the 400 KiB budget;
* every page named by the manifest exists, carries the image, shows the caption
  and points its anchor at or above the image;
* every image the site renders, from a link, an image tag, a ``srcset``, a
  ``poster``, a metadata tag, an inline style or a CSS ``url()``, is a
  registered, byte-identical copy of a source image under ``docs/images``;
* every internal link resolves to an exact built file or a directory index;
* no page, manifest, manifest source, manifest directory or manifest binary
  names a private project or a game asset, or points into the git-ignored
  ``local/`` folder or the
  private ``.internal/`` folder, including repeatedly percent-encoded and
  backslash forms.

Run it after ``npm run docs:build``. ``--self-test`` proves that the checker
catches each rule.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import hashlib
import html
import json
import posixpath
import re
import sys
import tempfile
import urllib.parse
import xml.etree.ElementTree as ElementTree
from pathlib import Path

MAX_WIDTH = 1600
MAX_BYTES = 400 * 1024
SITE_MANIFEST = "site/assets.json"
SITE_TOTAL_CEILING = 10 * 1024 * 1024
SITE_FILE_CEILING = 8 * 1024 * 1024
SITE_URL_PREFIX = "demo/"
SITE_URL_PREFIXES = (SITE_URL_PREFIX, "brand/")
LIGHT_MAP_ENCODINGS = {"rgb8": 3, "rgba16float": 8}
IMAGE_SUFFIXES = {".webp", ".avif", ".svg"}
RASTER_SUFFIXES = {
    ".webp",
    ".avif",
    ".png",
    ".jpg",
    ".jpeg",
    ".gif",
    ".bmp",
    ".tif",
    ".tiff",
}
CANDIDATE_SUFFIXES = IMAGE_SUFFIXES | RASTER_SUFFIXES
IMAGE_URL_SUFFIXES = CANDIDATE_SUFFIXES | {".ico", ".apng", ".jxl"}
TEXT_SUFFIXES = {
    ".md",
    ".py",
    ".json",
    ".mts",
    ".yml",
    ".yaml",
    ".toml",
    ".txt",
    ".rs",
    ".sh",
    ".html",
    ".css",
    ".ts",
    ".mjs",
    ".js",
}
SCRIPT_SUFFIXES = {".py", ".sh", ".js", ".mjs", ".ts", ".rb"}
PRIVACY_GUARD = "scripts/check_privacy.py"
PRIVACY_COMMAND = "python3 scripts/check_privacy.py"
PRIVACY_TOKEN = re.compile(r"[a-z0-9_-]+")
ALLOWED_SCHEMES = {"http", "https", "mailto"}
GAME_ASSETS = re.compile(r"\.(?:uasset|umap|upk)\b", re.IGNORECASE)
LOCAL_PATH = re.compile(r"(?:^|[^A-Za-z0-9_-])local/", re.IGNORECASE)
INTERNAL_PATH = re.compile(r"(?:^|[^A-Za-z0-9_.-])\.internal(?:/|$)", re.IGNORECASE)
REQUIRED_ENTRY_FIELDS = (
    "id",
    "pages",
    "source",
    "command",
    "alt",
    "caption",
    "files",
    "licence",
    "hash",
    "sha256",
)
IMG_TAG = re.compile(r"<img\b[^>]*>", re.IGNORECASE)
SOURCE_TAG = re.compile(r"<source\b[^>]*>", re.IGNORECASE)
OBJECT_TAG = re.compile(r"<object\b[^>]*>", re.IGNORECASE)
BODY_TAG = re.compile(r"<body\b[^>]*>", re.IGNORECASE)
LINK_TAG = re.compile(r"<link\b[^>]*>", re.IGNORECASE)
STYLE_BLOCK = re.compile(r"<style\b[^>]*>(.*?)</style>", re.IGNORECASE | re.DOTALL)
STYLE_ATTR = re.compile(
    r"\bstyle\s*=\s*(?:\"([^\"]*)\"|'([^']*)')", re.IGNORECASE
)
ITEMPROP_IMAGE_TAG = re.compile(
    r"<[^>]*\bitemprop\s*=\s*[\"']image[\"'][^>]*>", re.IGNORECASE
)
SRCSET_ATTR = re.compile(r"\bsrcset\s*=\s*[\"']([^\"']*)[\"']", re.IGNORECASE)
IMAGESRCSET_ATTR = re.compile(
    r"\bimagesrcset\s*=\s*[\"']([^\"']*)[\"']", re.IGNORECASE
)
ALT_ATTR = re.compile(r"\balt\s*=\s*[\"']([^\"']*)[\"']", re.IGNORECASE)
LINK_ATTR = re.compile(
    r"\b(?:xlink:href|href|src|poster|lowsrc)\s*=\s*[\"']([^\"']*)[\"']",
    re.IGNORECASE,
)
OBJECT_DATA = re.compile(r"\bdata\s*=\s*[\"']([^\"']*)[\"']", re.IGNORECASE)
BACKGROUND_ATTR = re.compile(r"\bbackground\s*=\s*[\"']([^\"']*)[\"']", re.IGNORECASE)
CONTENT_ATTR = re.compile(r"\bcontent\s*=\s*[\"']([^\"']*)[\"']", re.IGNORECASE)
META_TAG = re.compile(r"<meta\b[^>]*>", re.IGNORECASE)
META_PROPERTY = re.compile(
    r"\b(?:property|name)\s*=\s*[\"']([^\"']*)[\"']", re.IGNORECASE
)
META_CONTENT = re.compile(r"\bcontent\s*=\s*[\"']([^\"']*)[\"']", re.IGNORECASE)
IMAGE_META = {
    "og:image",
    "og:image:url",
    "og:image:secure_url",
    "twitter:image",
    "twitter:image:src",
    "msapplication-tileimage",
}
CSS_URL = re.compile(r"url\(\s*([\"']?)(.*?)\1\s*\)", re.IGNORECASE | re.DOTALL)
MARKDOWN_IMAGE = re.compile(r"!\[([^\]]*)\]\([^)]*\)")
MARKDOWN_HEADING = re.compile(r"^(#{1,6})\s+(.+?)\s*$", re.MULTILINE)
SHA256 = re.compile(r"[0-9a-f]{64}")


def fail(message: str) -> None:
    print(f"check_docs: {message}", file=sys.stderr)
    raise SystemExit(1)


def webp_dimensions(data: bytes) -> tuple[int, int]:
    if len(data) < 30 or data[:4] != b"RIFF" or data[8:12] != b"WEBP":
        raise ValueError("not a WebP file")
    chunk = data[12:16]
    if chunk == b"VP8 ":
        if data[23:26] != b"\x9d\x01\x2a":
            raise ValueError("not a VP8 key frame")
        width = int.from_bytes(data[26:28], "little") & 0x3FFF
        height = int.from_bytes(data[28:30], "little") & 0x3FFF
        return width, height
    if chunk == b"VP8L":
        if data[20] != 0x2F:
            raise ValueError("not a VP8L frame")
        bits = int.from_bytes(data[21:25], "little")
        return (bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1
    if chunk == b"VP8X":
        width = 1 + int.from_bytes(data[24:27], "little")
        height = 1 + int.from_bytes(data[27:30], "little")
        return width, height
    raise ValueError(f"unknown WebP chunk {chunk!r}")


def avif_dimensions(data: bytes) -> tuple[int, int]:
    index = data.find(b"ispe")
    if index < 0 or index + 16 > len(data):
        raise ValueError("no ispe box")
    width = int.from_bytes(data[index + 8 : index + 12], "big")
    height = int.from_bytes(data[index + 12 : index + 16], "big")
    return width, height


def svg_dimensions(text: str) -> tuple[int, int]:
    root = ElementTree.fromstring(text)

    def number(value: str | None) -> float | None:
        if not value:
            return None
        match = re.match(r"^\s*([0-9]+(?:\.[0-9]+)?)", value)
        return float(match.group(1)) if match else None

    width = number(root.get("width"))
    height = number(root.get("height"))
    if width is None or height is None:
        view_box = root.get("viewBox") or root.get("viewbox")
        if view_box:
            parts = re.split(r"[\s,]+", view_box.strip())
            if len(parts) == 4:
                width = width if width is not None else float(parts[2])
                height = height if height is not None else float(parts[3])
    if width is None or height is None:
        raise ValueError("the SVG has no width and height")
    return int(round(width)), int(round(height))


def image_dimensions(path: Path) -> tuple[int, int]:
    suffix = path.suffix.lower()
    if suffix == ".webp":
        return webp_dimensions(path.read_bytes())
    if suffix == ".avif":
        return avif_dimensions(path.read_bytes())
    if suffix == ".svg":
        return svg_dimensions(path.read_text(encoding="utf-8"))
    raise ValueError(f"unsupported image type {suffix}")


def normalise(text: str) -> str:
    return " ".join(text.split())


def decode_repeatedly(text: str) -> str:
    """Decode percent escapes and backslashes until the text stops changing."""
    for _ in range(5):
        decoded = urllib.parse.unquote(text).replace("\\", "/")
        if decoded == text:
            return text
        text = decoded
    return text


def decode_data_url(url: str) -> bytes | None:
    if not url.lower().startswith("data:"):
        return None
    header, separator, payload = url[5:].partition(",")
    if not separator:
        return None
    try:
        if ";base64" in header.lower():
            return base64.b64decode(payload)
        return urllib.parse.unquote_to_bytes(payload)
    except (ValueError, binascii.Error):
        return None


def is_image_url(url: str) -> bool:
    lowered = url.lower().strip()
    if lowered.startswith("data:"):
        return lowered.startswith("data:image/")
    path = lowered.split("#", 1)[0].split("?", 1)[0]
    return Path(path).suffix in IMAGE_URL_SUFFIXES


def slugify(text: str) -> str:
    text = re.sub(r"<[^>]+>", "", text)
    text = re.sub(r"[`*_]", "", text).lower()
    text = re.sub(r"[^a-z0-9\s-]", "", text)
    return re.sub(r"\s+", "-", text.strip())


def markdown_anchor_index(text: str, anchor: str) -> int:
    for match in MARKDOWN_HEADING.finditer(text):
        if slugify(match.group(2)) == anchor:
            return match.start()
    return -1


def html_anchor_index(text: str, anchor: str) -> int:
    return text.find(f'id="{anchor}"')


def html_image_index(text: str, alt: str) -> int:
    for tag in IMG_TAG.finditer(text):
        match = ALT_ATTR.search(tag.group(0))
        if match and html.unescape(match.group(1)) == alt:
            return tag.start()
    return -1


def markdown_image_index(text: str, alt: str) -> int:
    for match in MARKDOWN_IMAGE.finditer(text):
        if match.group(1).strip() == alt:
            return match.start()
    return -1


def page_has_caption(text: str, caption: str) -> bool:
    return normalise(caption) in normalise(text)


def resolve_manifest_page(
    root: Path, dist: Path, reference: str
) -> tuple[str, Path | None, str, str | None]:
    path, _, anchor = reference.partition("#")
    path = path.strip().lstrip("/")
    if not path:
        return "", None, anchor, f"page {reference} has no path"
    if path.startswith("..") or "/../" in path:
        return "", None, anchor, f"page {reference} points outside the site"
    if path in ("README", "README.md"):
        target = root / "README.md"
        if not target.is_file():
            return "markdown", None, anchor, f"page {reference} does not exist"
        return "markdown", target, anchor, None
    target = dist / path
    if not target.is_file():
        index = target / "index.html"
        if index.is_file():
            target = index
        else:
            return "html", None, anchor, f"page {reference} does not exist"
    return "html", target, anchor, None


def check_manifest_page(
    where: str, reference: str, entry: dict, root: Path, dist: Path
) -> list[str]:
    alt = entry.get("alt")
    caption = entry.get("caption")
    if not isinstance(alt, str) or not isinstance(caption, str):
        return []
    kind, target, anchor, problem = resolve_manifest_page(root, dist, reference)
    if problem or target is None:
        return [f"{where} {problem}"]
    text = target.read_text(encoding="utf-8", errors="replace")
    if kind == "markdown":
        anchor_index = markdown_anchor_index(text, anchor) if anchor else -1
        image_index = markdown_image_index(text, alt)
        if image_index < 0:
            image_index = html_image_index(text, alt)
    else:
        anchor_index = html_anchor_index(text, anchor) if anchor else -1
        image_index = html_image_index(text, alt)

    errors: list[str] = []
    if anchor and anchor_index < 0:
        errors.append(f"{where} page {reference} has no anchor {anchor}")
    if image_index < 0:
        errors.append(f"{where} page {reference} has no image with the alt {alt!r}")
    elif anchor and anchor_index >= 0 and anchor_index > image_index:
        errors.append(f"{where} page {reference} anchor points below the image")
    if not page_has_caption(text, caption):
        errors.append(f"{where} page {reference} does not show the manifest caption")
    return errors


def check_manifest(
    root: Path, dist: Path
) -> tuple[list[str], dict[str, str], list[str]]:
    errors: list[str] = []
    hashes: dict[str, str] = {}
    source_files: list[str] = []
    store = root / "docs" / "images"
    manifest_path = store / "shots.json"
    try:
        entries = json.loads(manifest_path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return [f"{manifest_path.relative_to(root)} is missing"], hashes, source_files
    except json.JSONDecodeError as error:
        return (
            [f"{manifest_path.relative_to(root)} is not valid JSON: {error}"],
            hashes,
            source_files,
        )

    if not isinstance(entries, list):
        return [f"{manifest_path.relative_to(root)} must hold a list"], hashes, source_files

    registered: set[Path] = set()
    seen_ids: set[str] = set()
    for index, entry in enumerate(entries):
        where = f"shots.json entry {index}"
        if not isinstance(entry, dict):
            errors.append(f"{where} must be an object")
            continue
        missing_field = False
        for field in REQUIRED_ENTRY_FIELDS:
            if field not in entry:
                errors.append(f"{where} is missing {field}")
                missing_field = True
        if missing_field:
            continue

        entry_id = entry["id"]
        if not isinstance(entry_id, str) or not entry_id:
            errors.append(f"{where} has no id")
        elif entry_id in seen_ids:
            errors.append(f"{where} repeats the id {entry_id!r}")
        else:
            seen_ids.add(entry_id)

        for field in ("alt", "caption", "licence", "command", "source"):
            value = entry[field]
            if not isinstance(value, str) or not value.strip():
                errors.append(f"{where} has no {field}")

        if not isinstance(entry["pages"], list) or not entry["pages"]:
            errors.append(f"{where} has no pages")
        else:
            for reference in entry["pages"]:
                if not isinstance(reference, str) or not reference.strip():
                    errors.append(f"{where} has an empty page entry")
                    continue
                errors.extend(check_manifest_page(where, reference, entry, root, dist))

        if not isinstance(entry["files"], list):
            errors.append(f"{where} files must be a list")
            files: list[str] = []
        else:
            files = [source for source in entry["files"] if isinstance(source, str)]
            for source in entry["files"]:
                if not isinstance(source, str) or not source:
                    errors.append(f"{where} has an empty files entry")
                elif not (root / source).exists():
                    errors.append(f"{where} names a missing source: {source}")
            source_files.extend(files)

        if entry["source"] != "scripted":
            errors.append(f"{where} source must be scripted")
        scripts = [source for source in files if Path(source).suffix.lower() in SCRIPT_SUFFIXES]
        command = entry["command"] if isinstance(entry["command"], str) else ""
        if not scripts:
            errors.append(f"{where} files list no script")
        elif not any(script in command for script in scripts):
            errors.append(f"{where} command does not name its script")

        image_path = entry["hash"]
        if not isinstance(image_path, str) or not image_path:
            errors.append(f"{where} has no hash path")
            continue
        image = (root / image_path).resolve()
        try:
            image.relative_to(store.resolve())
        except ValueError:
            errors.append(f"{where} points outside docs/images: {image_path}")
            continue
        if not image.is_file():
            errors.append(f"{where} names a missing image: {image_path}")
            continue
        registered.add(image)

        if image.suffix.lower() not in IMAGE_SUFFIXES:
            errors.append(
                f"{image_path} is {image.suffix or 'extension-free'}; use WebP, AVIF or SVG"
            )
        size = image.stat().st_size
        if size > MAX_BYTES:
            errors.append(
                f"{image_path} is {size:,} bytes, over the {MAX_BYTES:,}-byte budget"
            )
        try:
            width, height = image_dimensions(image)
        except (ValueError, ElementTree.ParseError, OSError, UnicodeDecodeError) as error:
            errors.append(f"{image_path} has no readable size: {error}")
        else:
            if width > MAX_WIDTH:
                errors.append(
                    f"{image_path} is {width} pixels wide, over the {MAX_WIDTH}-pixel limit"
                )
            if height <= 0 or width <= 0:
                errors.append(f"{image_path} has an invalid size {width} x {height}")

        actual = hashlib.sha256(image.read_bytes()).hexdigest()
        hashes[actual] = image_path
        recorded = entry["sha256"]
        if not isinstance(recorded, str) or not SHA256.fullmatch(recorded):
            errors.append(f"{where} has no valid sha256")
        elif actual != recorded:
            errors.append(f"{where} sha256 does not match {image_path}")

    for image in sorted(store.rglob("*")):
        if image.is_file() and image.suffix.lower() in CANDIDATE_SUFFIXES:
            if image.resolve() not in registered:
                errors.append(
                    f"{image.relative_to(root)} is not registered in shots.json"
                )
    return errors, hashes, source_files


def check_public_folder(root: Path) -> list[str]:
    errors: list[str] = []
    public = root / "docs" / "public"
    if not public.is_dir():
        return errors
    for image in sorted(public.rglob("*")):
        if image.is_file() and image.suffix.lower() in CANDIDATE_SUFFIXES:
            errors.append(
                f"{image.relative_to(root)} is in the VitePress public folder; "
                "register every image under docs/images"
            )
    return errors


def privacy_hashes(root: Path) -> tuple[set[str] | None, str | None]:
    """Read the deny-list hashes from the CI privacy guard, the canonical copy."""
    workflow = root / ".github" / "workflows" / "ci.yml"
    try:
        text = workflow.read_text(encoding="utf-8")
    except OSError:
        return (
            None,
            "cannot read .github/workflows/ci.yml; the privacy deny list is required",
        )
    if PRIVACY_COMMAND not in text:
        return None, "the CI privacy step has no privacy deny list"
    try:
        source = (root / PRIVACY_GUARD).read_text(encoding="utf-8")
    except OSError:
        return (
            None,
            f"cannot read {PRIVACY_GUARD}; the privacy deny list is required",
        )
    hashes = set(re.findall(r"\b[0-9a-f]{64}\b", source))
    if not hashes:
        return None, "the privacy deny list has no hashes"
    return hashes, None


def check_privacy(root: Path, source_files: list[str]) -> list[str]:
    errors: list[str] = []
    hashes, problem = privacy_hashes(root)
    if problem:
        errors.append(problem)

    text_files: set[Path] = {
        root / "README.md",
        root / "docs" / "images" / "shots.json",
        root / "docs" / ".vitepress" / "config.mts",
        root / "package.json",
        root / "site" / "assets.json",
        root / "scripts" / "site_assets.py",
    }
    binary_files: set[Path] = set()
    docs = root / "docs"
    if docs.is_dir():
        text_files.update(path for path in docs.rglob("*.md") if path.is_file())
    visuals = root / "scripts" / "visuals"
    if visuals.is_dir():
        text_files.update(path for path in visuals.glob("*") if path.is_file())
    site = root / "site"
    if site.is_dir():
        for path in site.rglob("*"):
            if not path.is_file() or "node_modules" in path.parts:
                continue
            if path.suffix.lower() in TEXT_SUFFIXES:
                text_files.add(path)
            else:
                binary_files.add(path)
    for source in source_files:
        candidate = root / source
        if candidate.is_dir():
            for nested in candidate.rglob("*"):
                if not nested.is_file():
                    continue
                if nested.suffix.lower() in TEXT_SUFFIXES:
                    text_files.add(nested)
                else:
                    binary_files.add(nested)
        elif candidate.is_file():
            if candidate.suffix.lower() in TEXT_SUFFIXES:
                text_files.add(candidate)
            else:
                binary_files.add(candidate)

    for path in sorted(text_files):
        if not path.is_file():
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        for line_number, line in enumerate(text.splitlines(), start=1):
            normalized = decode_repeatedly(line)
            snippet = line.strip()[:120]
            if hashes is not None and any(
                hashlib.sha256(token.encode("utf-8")).hexdigest() in hashes
                for token in PRIVACY_TOKEN.findall(normalized.lower())
            ):
                errors.append(
                    f"{path.relative_to(root)}:{line_number} names a private project"
                )
            if GAME_ASSETS.search(normalized):
                errors.append(
                    f"{path.relative_to(root)}:{line_number} names a game asset: {snippet}"
                )
            if LOCAL_PATH.search(normalized):
                errors.append(
                    f"{path.relative_to(root)}:{line_number} points into the "
                    f"git-ignored local/ folder: {snippet}"
                )
            if INTERNAL_PATH.search(normalized):
                errors.append(
                    f"{path.relative_to(root)}:{line_number} points into the "
                    f".internal/ folder: {snippet}"
                )

    for path in sorted(binary_files):
        raw = path.read_bytes()
        normalized = decode_repeatedly(raw.decode("latin-1", errors="replace"))
        if hashes is not None and any(
            hashlib.sha256(token.encode("utf-8")).hexdigest() in hashes
            for token in PRIVACY_TOKEN.findall(normalized.lower())
        ):
            errors.append(
                f"{path.relative_to(root)}: binary data names a private project"
            )
        if LOCAL_PATH.search(normalized):
            errors.append(
                f"{path.relative_to(root)}: binary data points into the "
                "git-ignored local/ folder"
            )
        if INTERNAL_PATH.search(normalized):
            errors.append(
                f"{path.relative_to(root)}: binary data points into the "
                ".internal/ folder"
            )
    return errors


def configured_base(root: Path) -> str:
    config = root / "docs" / ".vitepress" / "config.mts"
    try:
        text = config.read_text(encoding="utf-8")
    except FileNotFoundError:
        return "/"
    match = re.search(r"base\s*:\s*[\"']([^\"']+)[\"']", text)
    if not match:
        return "/"
    base = match.group(1)
    return base if base.endswith("/") else base + "/"


def resolve_link_target(
    page: Path, dist: Path, url_path: str
) -> tuple[Path | None, str | None]:
    if url_path.startswith("/"):
        relative = url_path.lstrip("/")
    else:
        page_directory = posixpath.dirname(page.relative_to(dist).as_posix())
        relative = posixpath.normpath(posixpath.join(page_directory, url_path))
    if relative in ("..",) or relative.startswith("../"):
        return None, "points outside the site"
    if url_path.endswith("/"):
        candidates = [dist / relative / "index.html"]
    elif not relative:
        candidates = [dist / "index.html"]
    else:
        candidates = [dist / relative, dist / relative / "index.html"]
    for candidate in candidates:
        if candidate.is_file():
            return candidate, None
    return None, "does not exist"


def resolve_asset_target(
    page: Path, dist: Path, url_path: str
) -> tuple[Path | None, str | None]:
    if url_path.startswith("/"):
        relative = url_path.lstrip("/")
    else:
        page_directory = posixpath.dirname(page.relative_to(dist).as_posix())
        relative = posixpath.normpath(posixpath.join(page_directory, url_path))
    if relative == ".." or relative.startswith("../"):
        return None, "points outside the site"
    target = dist / relative
    if not target.is_file():
        return None, "does not exist"
    return target, None


def page_has_anchor(page: Path, anchor: str) -> bool:
    try:
        text = page.read_text(encoding="utf-8")
    except OSError:
        return False
    escaped = html.escape(anchor, quote=True)
    return (
        f'id="{anchor}"' in text
        or f'id="{escaped}"' in text
        or f'name="{anchor}"' in text
    )


def parse_srcset(value: str) -> list[str]:
    urls: list[str] = []
    for candidate in value.split(","):
        candidate = candidate.strip()
        if not candidate:
            continue
        url = candidate.split()[0].strip("\"'")
        if url:
            urls.append(url)
    return urls


def check_image_reference(
    page: Path,
    dist: Path,
    base: str,
    url: str,
    registered_hashes: dict[str, str],
    errors: list[str],
) -> None:
    url = html.unescape(url).strip()
    if not url or url.startswith("#"):
        return
    if url.lower().startswith("data:"):
        payload = decode_data_url(url)
        if (
            payload is None
            or hashlib.sha256(payload).hexdigest() not in registered_hashes
        ):
            errors.append(
                f"{page.relative_to(dist)} inline data image has no manifest entry"
            )
        return
    if url.startswith("//"):
        errors.append(
            f"{page.relative_to(dist)} uses the external image {url}, "
            "which has no manifest entry"
        )
        return
    scheme = re.match(r"^([A-Za-z][A-Za-z0-9+.-]*):", url)
    if scheme:
        name = scheme.group(1).lower()
        if name in {"http", "https"}:
            errors.append(
                f"{page.relative_to(dist)} uses the external image {url}, "
                "which has no manifest entry"
            )
        else:
            errors.append(
                f"{page.relative_to(dist)} uses the {name} scheme in image {url}"
            )
        return
    url = url.split("#", 1)[0].split("?", 1)[0]
    if not url:
        return
    if url.startswith("/"):
        if not url.startswith(base):
            errors.append(
                f"{page.relative_to(dist)} image {url} is outside the {base} base path"
            )
            return
        url_path = "/" + url[len(base) :]
    else:
        url_path = url
    target, problem = resolve_asset_target(page, dist, url_path)
    if problem or target is None:
        errors.append(f"{page.relative_to(dist)} image {url} {problem}")
        return
    digest = hashlib.sha256(target.read_bytes()).hexdigest()
    if digest not in registered_hashes:
        errors.append(
            f"{page.relative_to(dist)} image {url} has no manifest entry"
        )


def check_link_reference(
    page: Path, dist: Path, base: str, url: str, errors: list[str]
) -> None:
    url = html.unescape(url).strip()
    if not url or url.startswith("//"):
        return
    scheme = re.match(r"^([A-Za-z][A-Za-z0-9+.-]*):", url)
    if scheme:
        name = scheme.group(1).lower()
        if name not in ALLOWED_SCHEMES:
            errors.append(
                f"{page.relative_to(dist)} uses the {name} scheme in {url}"
            )
        return
    fragment = ""
    if url.startswith("#"):
        fragment = url[1:]
        url = ""
    elif "#" in url:
        url, fragment = url.split("#", 1)
    url = url.split("?", 1)[0]
    if not url:
        if fragment and not page_has_anchor(page, urllib.parse.unquote(fragment)):
            errors.append(
                f"{page.relative_to(dist)} links to #{fragment}, "
                "whose anchor does not exist"
            )
        return
    if url.startswith("/"):
        if not url.startswith(base):
            errors.append(
                f"{page.relative_to(dist)} links to {url}, which is outside "
                f"the {base} base path"
            )
            return
        url_path = "/" + url[len(base) :]
    else:
        url_path = url
    target, problem = resolve_link_target(page, dist, url_path)
    if problem or target is None:
        errors.append(
            f"{page.relative_to(dist)} links to {url}, which {problem}"
        )
        return
    if fragment and target.suffix.lower() == ".html":
        anchor = urllib.parse.unquote(fragment)
        if not page_has_anchor(target, anchor):
            errors.append(
                f"{page.relative_to(dist)} links to {url}, "
                "whose anchor does not exist"
            )


def check_derived_description(
    root: Path,
    data: dict,
    description: dict,
    key: str,
    expected_side: object,
    require_removal: bool,
    note: str | None = None,
) -> list[str]:
    """Check a bake description against the base, its page side and its removed lights."""
    errors: list[str] = []
    if require_removal and (not isinstance(note, str) or not note):
        errors.append(f"{SITE_MANIFEST} has no nightPageNote")
    derived = data.get(key)
    if not isinstance(derived, dict):
        return [f"{SITE_MANIFEST} names no {key}"]
    page_side = derived.get("pageSide")
    if page_side != expected_side:
        errors.append(
            f"{SITE_MANIFEST} {key} page side {page_side!r} differs from "
            f"{expected_side!r}"
        )
    removed = derived.get("removedLights", [])
    if removed is None:
        removed = []
    if not isinstance(removed, list) or not all(
        isinstance(name, str) and name for name in removed
    ):
        errors.append(f"{SITE_MANIFEST} {key} has invalid removed lights")
        removed = []
    elif require_removal and not removed:
        errors.append(f"{SITE_MANIFEST} {key} removes no light")
    base_lights = [light.get("name") for light in description.get("lights", [])]
    for name in removed:
        if name not in base_lights:
            errors.append(
                f"{SITE_MANIFEST} {key} removes a light the base bake does not "
                f"hold: {name!r}"
            )
    removed_groups = derived.get("removedGroups", [])
    if removed_groups is None:
        removed_groups = []
    if not isinstance(removed_groups, list) or not all(
        isinstance(name, str) and name for name in removed_groups
    ):
        errors.append(f"{SITE_MANIFEST} {key} has invalid removed groups")
        removed_groups = []
    elif require_removal and not removed_groups:
        errors.append(f"{SITE_MANIFEST} {key} removes no group")
    base_groups = [group.get("name") for group in description.get("groups", [])]
    for name in removed_groups:
        if name not in base_groups:
            errors.append(
                f"{SITE_MANIFEST} {key} removes a group the base bake does not "
                f"hold: {name!r}"
            )
    path = derived.get("path")
    chapter = root / path if isinstance(path, str) else None
    if chapter is None or not chapter.is_file():
        errors.append(f"{SITE_MANIFEST} names no existing {key}")
        return errors
    if hashlib.sha256(chapter.read_bytes()).hexdigest() != derived.get("sha256"):
        errors.append(f"{path} does not match its recorded sha256")
    try:
        applied = json.loads(chapter.read_text(encoding="utf-8"))
    except json.JSONDecodeError:
        return errors + [f"{path} is not valid JSON"]
    if description:
        try:
            scene_names = {
                Path(entry["url"]).name
                for entry in data.get("files", [])
                if isinstance(entry, dict)
                and isinstance(entry.get("url"), str)
                and entry["url"].startswith(SITE_URL_PREFIX)
                and Path(entry["url"]).suffix.lower() == ".glb"
            }
            if len(scene_names) != 1:
                errors.append(
                    f"{SITE_MANIFEST} must list exactly one scene file"
                )
                return errors
            expected = json.loads(json.dumps(description))
            expected["scene"]["file"] = scene_names.pop()
            expected["pages"][0]["width"] = page_side
            expected["pages"][0]["height"] = page_side
            expected["lights"] = [
                light
                for light in expected.get("lights", [])
                if light.get("name") not in removed
            ]
            expected["groups"] = [
                group
                for group in expected.get("groups", [])
                if group.get("name") not in removed_groups
            ]
            if note:
                expected["nightPageNote"] = note
        except (KeyError, IndexError, TypeError):
            errors.append(f"{SITE_MANIFEST} base description is malformed")
        else:
            if applied != expected:
                errors.append(
                    f"{path} is not the base description with the site page side, "
                    "scene name, removed lights and groups"
                )
    return errors


def check_light_map(
    root: Path,
    entries: dict[str, dict],
    suffix: str,
    expected_side: object,
) -> list[str]:
    """Check one encoded light map and its radiance payload against the manifest."""
    errors: list[str] = []
    metadata_path = next(
        (path for path in entries if path.endswith(suffix)), None
    )
    if metadata_path is None:
        return [f"{SITE_MANIFEST} names no {suffix.lstrip('/')}"]
    try:
        metadata = json.loads((root / metadata_path).read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        return [f"{metadata_path} is not valid JSON: {error}"]
    if metadata.get("format") != "null3d.baked-light":
        errors.append(f"{metadata_path} is not a Null3D baked-light file")
    if metadata.get("version") != 2 or metadata.get("kind") != "light-map":
        errors.append(f"{metadata_path} is not a version 2 light map")
    encoding = metadata.get("encoding")
    if encoding not in LIGHT_MAP_ENCODINGS:
        errors.append(f"{metadata_path} has an unknown encoding {encoding!r}")
    width = metadata.get("width")
    height = metadata.get("height")
    if (
        not isinstance(width, int)
        or not isinstance(height, int)
        or width < 1
        or height < 1
    ):
        errors.append(f"{metadata_path} has an invalid size")
        width = height = 0
    if expected_side != width or width != height:
        errors.append(
            f"{metadata_path} is {width} x {height}, not the recorded page side "
            f"{expected_side!r}"
        )
    payload_name = metadata.get("radianceFile")
    if (
        not isinstance(payload_name, str)
        or not payload_name
        or Path(payload_name).name != payload_name
        or payload_name in (".", "..")
    ):
        errors.append(f"{metadata_path} names an invalid radiance file")
        return errors
    payload_path = (root / metadata_path).with_name(payload_name)
    relative_payload = str(payload_path.relative_to(root))
    entry = entries.get(relative_payload)
    if entry is None:
        errors.append(f"{SITE_MANIFEST} does not list the payload {relative_payload}")
    elif entry.get("url") != f"{SITE_URL_PREFIX}{payload_name}":
        errors.append(f"{relative_payload} has the wrong site url")
    if not payload_path.is_file():
        errors.append(f"{relative_payload} is missing")
    elif encoding in LIGHT_MAP_ENCODINGS:
        expected = width * height * LIGHT_MAP_ENCODINGS[encoding]
        actual = payload_path.stat().st_size
        if actual != expected:
            errors.append(
                f"{relative_payload} is {actual:,} bytes; "
                f"{width} x {height} {encoding} needs {expected:,}"
            )
    return errors


def check_site_assets(root: Path, dist: Path) -> list[str]:
    """Check the demo's generated binaries against their manifest and budget."""
    manifest_path = root / SITE_MANIFEST
    if not manifest_path.is_file():
        if (root / "site").is_dir():
            return [f"{SITE_MANIFEST} is missing"]
        return []
    errors: list[str] = []
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        return [f"{SITE_MANIFEST} is not valid JSON: {error}"]
    if not isinstance(data, dict):
        return [f"{SITE_MANIFEST} must hold an object"]

    if data.get("source") != "scripted":
        errors.append(f"{SITE_MANIFEST} source must be scripted")
    script = data.get("script")
    if not isinstance(script, str) or not (root / script).is_file():
        errors.append(f"{SITE_MANIFEST} names no existing script")
    elif Path(script).suffix.lower() not in SCRIPT_SUFFIXES:
        errors.append(f"{SITE_MANIFEST} script is not a script file")

    for field in (
        "buildCommand",
        "bakeCommand",
        "nightBakeCommand",
        "encodeCommand",
        "nightEncodeCommand",
        "cliVersion",
        "engineVersion",
    ):
        if not isinstance(data.get(field), str) or not data[field].strip():
            errors.append(f"{SITE_MANIFEST} has no {field}")

    package_path = root / "package.json"
    try:
        package = json.loads(package_path.read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        package = {}
    pinned = {
        **package.get("dependencies", {}),
        **package.get("devDependencies", {}),
    }
    for name in ("@null3d/engine", "@null3d/controls", "@null3d/vite-plugin"):
        if pinned.get(name) != data.get("engineVersion"):
            errors.append(
                f"package.json pins {name} at {pinned.get(name)!r}, "
                f"but the site manifest names {data.get('engineVersion')!r}"
            )
    if isinstance(data.get("cliVersion"), str):
        for field in ("encodeCommand", "nightEncodeCommand"):
            command = data.get(field, "")
            if data["cliVersion"] not in command:
                errors.append(
                    f"{SITE_MANIFEST} {field} does not name its CLI version"
                )

    base_path = data.get("baseBakeDescription")
    description: dict = {}
    if not isinstance(base_path, str) or not (root / base_path).is_file():
        errors.append(f"{SITE_MANIFEST} names no existing base bake description")
    else:
        base_file = root / base_path
        if hashlib.sha256(base_file.read_bytes()).hexdigest() != data.get(
            "baseBakeDescriptionSha256"
        ):
            errors.append(f"{base_path} does not match its recorded sha256")
        try:
            description = json.loads(base_file.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            description = {}
        if description.get("settings") != data.get("settings"):
            errors.append(
                f"{SITE_MANIFEST} settings differ from {base_path}"
            )

    if not isinstance(data.get("pageSide"), int):
        errors.append(f"{SITE_MANIFEST} has no pageSide")
    night_side = data.get("nightPageSide")
    if not isinstance(night_side, int) or night_side < 1:
        errors.append(f"{SITE_MANIFEST} has no nightPageSide")
    errors.extend(
        check_derived_description(
            root,
            data,
            description,
            "derivedBakeDescription",
            data.get("pageSide"),
            False,
        )
    )
    night_path = data.get("nightBakeDescription")
    night_base = description
    require_removal = True
    if isinstance(night_path, str) and (root / night_path).is_file():
        night_file = root / night_path
        if hashlib.sha256(night_file.read_bytes()).hexdigest() != data.get(
            "nightBakeDescriptionSha256"
        ):
            errors.append(f"{night_path} does not match its recorded sha256")
        try:
            night_base = json.loads(night_file.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            errors.append(f"{night_path} is not valid JSON")
        else:
            if night_base.get("settings") != data.get("settings"):
                errors.append(f"the night settings differ from {night_path}")
            require_removal = False
    errors.extend(
        check_derived_description(
            root,
            data,
            night_base,
            "nightDerivedBakeDescription",
            night_side,
            require_removal,
            data.get("nightPageNote"),
        )
    )

    files = data.get("files")
    if not isinstance(files, list) or not files:
        return errors + [f"{SITE_MANIFEST} has no files"]
    entries: dict[str, dict] = {}
    total = 0
    recorded_total = data.get("totalBytes")
    budget = data.get("budget") if isinstance(data.get("budget"), dict) else {}
    total_budget = budget.get("totalBytes")
    file_budget = budget.get("fileBytes")
    if not isinstance(total_budget, int) or total_budget > SITE_TOTAL_CEILING:
        errors.append(
            f"{SITE_MANIFEST} total budget must be at most {SITE_TOTAL_CEILING:,} bytes"
        )
        total_budget = SITE_TOTAL_CEILING
    if not isinstance(file_budget, int) or file_budget > SITE_FILE_CEILING:
        errors.append(
            f"{SITE_MANIFEST} file budget must be at most {SITE_FILE_CEILING:,} bytes"
        )
        file_budget = SITE_FILE_CEILING

    for index, entry in enumerate(files):
        where = f"{SITE_MANIFEST} file {index}"
        if not isinstance(entry, dict):
            errors.append(f"{where} must be an object")
            continue
        path_value = entry.get("path")
        url = entry.get("url")
        if not isinstance(path_value, str) or not path_value:
            errors.append(f"{where} has no path")
            continue
        source = root / path_value
        if not source.is_file():
            errors.append(f"{where} names a missing file: {path_value}")
            continue
        size = source.stat().st_size
        digest = hashlib.sha256(source.read_bytes()).hexdigest()
        if entry.get("bytes") != size:
            errors.append(f"{where} records {entry.get('bytes')!r} bytes, not {size:,}")
        if entry.get("sha256") != digest:
            errors.append(f"{where} sha256 does not match {path_value}")
        if size > file_budget:
            errors.append(
                f"{where} is {size:,} bytes, over the {file_budget:,}-byte budget"
            )
        entries[path_value] = entry
        total += size
        if isinstance(url, str) and url.startswith(SITE_URL_PREFIXES):
            built = dist / url
            if not built.is_file():
                errors.append(f"{where} has no built copy at {url}")
            elif hashlib.sha256(built.read_bytes()).hexdigest() != digest:
                errors.append(f"{where} built copy at {url} differs from its source")
        else:
            errors.append(
                f"{where} url must start with one of {SITE_URL_PREFIXES!r}"
            )

    if total > total_budget:
        errors.append(
            f"the demo payload is {total:,} bytes, over the {total_budget:,}-byte budget"
        )
    if recorded_total != total:
        errors.append(
            f"{SITE_MANIFEST} records {recorded_total!r} total bytes, not {total:,}"
        )

    day_map = next(
        (path for path in entries if path.endswith("/light-map.json")), None
    )
    night_map = next(
        (path for path in entries if path.endswith("/light-map-night.json")), None
    )
    errors.extend(
        check_light_map(root, entries, "/light-map.json", data.get("pageSide"))
    )
    errors.extend(
        check_light_map(root, entries, "/light-map-night.json", night_side)
    )

    config_entry = next(
        (path for path in entries if path.endswith("/demo.json")), None
    )
    if config_entry is None:
        errors.append(f"{SITE_MANIFEST} names no demo.json")
    else:
        try:
            config = json.loads((root / config_entry).read_text(encoding="utf-8"))
        except json.JSONDecodeError as error:
            errors.append(f"{config_entry} is not valid JSON: {error}")
        else:
            for field in ("litMaterials", "lightNames"):
                values = config.get(field)
                if (
                    not isinstance(values, list)
                    or not values
                    or not all(isinstance(value, str) and value for value in values)
                ):
                    errors.append(f"{config_entry} has no {field}")
                elif len(set(values)) != len(values):
                    errors.append(f"{config_entry} repeats a name in {field}")
            intensity = config.get("lightMapIntensity")
            if (
                not isinstance(intensity, (int, float))
                or isinstance(intensity, bool)
                or not intensity > 0
            ):
                errors.append(f"{config_entry} has no positive lightMapIntensity")
            camera = config.get("camera")
            if not isinstance(camera, dict):
                errors.append(f"{config_entry} has no camera")
            else:
                for field in ("position", "target"):
                    values = camera.get(field)
                    if (
                        not isinstance(values, list)
                        or len(values) != 3
                        or not all(
                            isinstance(value, (int, float))
                            and not isinstance(value, bool)
                            and value == value
                            and abs(value) != float("inf")
                            for value in values
                        )
                    ):
                        errors.append(f"{config_entry} camera has no valid {field}")
            uv_set = config.get("uvSet")
            if (
                not isinstance(uv_set, int)
                or isinstance(uv_set, bool)
                or uv_set not in (0, 1)
            ):
                errors.append(f"{config_entry} has no uvSet of 0 or 1")
            for field, map_path in (
                ("lightMap", day_map),
                ("nightLightMap", night_map),
            ):
                if map_path is None or config.get(field) != Path(map_path).name:
                    errors.append(
                        f"{config_entry} {field} does not name the {field} asset"
                    )
            look = config.get("look")
            if not isinstance(look, dict):
                errors.append(f"{config_entry} has no day and night look")
            else:
                for mode in ("day", "night"):
                    values = look.get(mode)
                    if not isinstance(values, dict):
                        errors.append(f"{config_entry} has no {mode} look")
                        continue
                    background = values.get("background")
                    environment = values.get("environment")
                    exposure = values.get("exposure")
                    if not isinstance(background, str) or not background:
                        errors.append(
                            f"{config_entry} {mode} look has no background"
                        )
                    if (
                        not isinstance(environment, (int, float))
                        or isinstance(environment, bool)
                        or environment < 0
                    ):
                        errors.append(
                            f"{config_entry} {mode} look has no environment strength"
                        )
                    if (
                        not isinstance(exposure, (int, float))
                        or isinstance(exposure, bool)
                        or exposure <= 0
                    ):
                        errors.append(
                            f"{config_entry} {mode} look has no positive exposure"
                        )
    return errors


def check_site(dist: Path, base: str, registered_hashes: dict[str, str]) -> list[str]:
    errors: list[str] = []
    if not dist.is_dir():
        return [f"{dist} does not exist; build the site first"]
    for page in sorted(dist.rglob("*.html")):
        text = page.read_text(encoding="utf-8", errors="replace")
        for tag in IMG_TAG.finditer(text):
            for value in SRCSET_ATTR.findall(tag.group(0)):
                for url in parse_srcset(value):
                    check_image_reference(
                        page, dist, base, url, registered_hashes, errors
                    )
        for tag in SOURCE_TAG.finditer(text):
            for value in SRCSET_ATTR.findall(tag.group(0)):
                for url in parse_srcset(value):
                    check_image_reference(
                        page, dist, base, url, registered_hashes, errors
                    )
        for tag in LINK_TAG.finditer(text):
            for value in IMAGESRCSET_ATTR.findall(tag.group(0)):
                for url in parse_srcset(value):
                    check_image_reference(
                        page, dist, base, url, registered_hashes, errors
                    )
        for tag in OBJECT_TAG.finditer(text):
            for value in OBJECT_DATA.findall(tag.group(0)):
                if is_image_url(html.unescape(value).strip()):
                    check_image_reference(
                        page, dist, base, value, registered_hashes, errors
                    )
                else:
                    check_link_reference(page, dist, base, value, errors)
        for tag in BODY_TAG.finditer(text):
            for value in BACKGROUND_ATTR.findall(tag.group(0)):
                check_image_reference(
                    page, dist, base, value, registered_hashes, errors
                )
        for tag in ITEMPROP_IMAGE_TAG.finditer(text):
            content = CONTENT_ATTR.search(tag.group(0))
            if content:
                check_image_reference(
                    page, dist, base, content.group(1), registered_hashes, errors
                )
        for match in LINK_ATTR.finditer(text):
            url = match.group(1)
            if is_image_url(html.unescape(url).strip()):
                check_image_reference(
                    page, dist, base, url, registered_hashes, errors
                )
            else:
                check_link_reference(page, dist, base, url, errors)
        for tag in META_TAG.finditer(text):
            prop = META_PROPERTY.search(tag.group(0))
            content = META_CONTENT.search(tag.group(0))
            if prop and content and prop.group(1).lower() in IMAGE_META:
                check_image_reference(
                    page, dist, base, content.group(1), registered_hashes, errors
                )
        style_blocks = STYLE_BLOCK.findall(text)
        style_attributes = [
            first or second for first, second in STYLE_ATTR.findall(text)
        ]
        for inline_css in style_blocks + style_attributes:
            for match in CSS_URL.finditer(inline_css):
                url = html.unescape(match.group(2)).strip()
                if is_image_url(url):
                    check_image_reference(
                        page, dist, base, url, registered_hashes, errors
                    )
    # VitePress inlines its theme icons as data: URIs in its own stylesheet.
    # Those are theme chrome, not documentation figures, so data URLs in the
    # built stylesheets are skipped. Inline content data images are checked
    # above and must be registered.
    for stylesheet in sorted(dist.rglob("*.css")):
        text = stylesheet.read_text(encoding="utf-8", errors="replace")
        for match in CSS_URL.finditer(text):
            url = html.unescape(match.group(2)).strip()
            if url.lower().startswith("data:") or not is_image_url(url):
                continue
            check_image_reference(
                stylesheet, dist, base, url, registered_hashes, errors
            )
    return errors


README_MEDIA_URL = re.compile(
    r"https://raw\.githubusercontent\.com/null3d-engine/tandoor/"
    r"([^/\"'\s)<>]+)/(readme-demo-[^\"'\s)<>]+)"
)
COMMIT = re.compile(r"[0-9a-f]{40}")


def check_readme_media_pin(root: Path) -> list[str]:
    manifest_path = root / "scripts" / "visuals" / "readme-media.json"
    readme = root / "README.md"
    if not manifest_path.is_file() or not readme.is_file():
        return []
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return []
    commit = manifest.get("commit")
    if not isinstance(commit, str) or not COMMIT.fullmatch(commit):
        return []
    text = readme.read_text(encoding="utf-8", errors="replace")
    errors: list[str] = []
    for match in README_MEDIA_URL.finditer(text):
        if match.group(1) != commit:
            errors.append(
                f"README.md uses the mutable readme-media URL {match.group(0)}; "
                f"use the commit {commit}"
            )
    return errors


def site_asset_image_hashes(root: Path) -> dict[str, str]:
    """The hashes of the images that the site manifest registers."""
    try:
        data = json.loads((root / SITE_MANIFEST).read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        return {}
    files = data.get("files") if isinstance(data, dict) else None
    if not isinstance(files, list):
        return {}
    known: dict[str, str] = {}
    for entry in files:
        if not isinstance(entry, dict):
            continue
        url = entry.get("url")
        digest = entry.get("sha256")
        if not isinstance(url, str) or not isinstance(digest, str):
            continue
        if Path(url).suffix.lower() in IMAGE_SUFFIXES:
            known[digest] = f"{SITE_MANIFEST} {url}"
    return known


def run_checks(root: Path, dist: Path, base: str) -> list[str]:
    manifest_errors, hashes, source_files = check_manifest(root, dist)
    hashes.update(site_asset_image_hashes(root))
    errors = list(manifest_errors)
    errors.extend(check_public_folder(root))
    errors.extend(check_site_assets(root, dist))
    errors.extend(check_privacy(root, source_files))
    errors.extend(check_readme_media_pin(root))
    errors.extend(check_site(dist, base, hashes))
    return errors


def self_test() -> None:
    with tempfile.TemporaryDirectory(prefix="tandoor-docs-check-") as temporary:
        root = Path(temporary)
        docs = root / "docs"
        images = docs / "images"
        dist = docs / ".vitepress" / "dist"
        assets = dist / "assets"
        for directory in (
            images,
            docs / ".vitepress",
            docs / "decisions",
            docs / "public",
            root / ".github" / "workflows",
            root / "scripts",
            assets,
            dist / "other",
        ):
            directory.mkdir(parents=True, exist_ok=True)

        actual_workflow = (
            Path(__file__).resolve().parents[1] / ".github" / "workflows" / "ci.yml"
        )
        if not actual_workflow.is_file():
            fail("the self-test needs .github/workflows/ci.yml for the deny list")
        workflow_text = actual_workflow.read_text(encoding="utf-8")
        if PRIVACY_COMMAND not in workflow_text:
            fail("the self-test needs the CI privacy step to run the guard")
        (root / ".github" / "workflows" / "ci.yml").write_text(
            workflow_text, encoding="utf-8"
        )
        self_name = "selftesttoken"
        self_hash = hashlib.sha256(self_name.encode("utf-8")).hexdigest()
        (root / "scripts" / "check_privacy.py").write_text(
            "#!/usr/bin/env python3\n"
            '"""Self-test guard."""\n\n'
            f'DENIED = {{"{self_hash}"}}\n',
            encoding="utf-8",
        )

        base = "/tandoor/"
        (docs / ".vitepress" / "config.mts").write_text(
            f'export default {{ base: "{base}" }}\n', encoding="utf-8"
        )

        small = '<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"></svg>'
        (images / "small.svg").write_text(small, encoding="utf-8")
        (images / "clip.svg").write_text(small, encoding="utf-8")
        (images / "alt.svg").write_text(small, encoding="utf-8")
        (images / "big.svg").write_text(
            '<svg xmlns="http://www.w3.org/2000/svg" width="1700" height="500"></svg>',
            encoding="utf-8",
        )
        (images / "extra.png").write_bytes(b"unregistered image")
        (docs / "public" / "public.svg").write_text(small, encoding="utf-8")
        (root / "fixtures" / "demo" / "textures").mkdir(parents=True, exist_ok=True)
        (root / "fixtures" / "demo" / "textures" / "notes.md").write_text(
            f"# Texture notes\n\n{self_name}\n", encoding="utf-8"
        )
        (root / "fixtures" / "demo" / "model.glb").write_bytes(
            b"\x00\x01" + self_name.encode("utf-8")
        )
        (root / "scripts" / "fixture.py").write_text(
            "# The fixture script for the checker self-test.\n"
            f"# {self_name}\n",
            encoding="utf-8",
        )
        (docs / "decisions" / "private.md").write_text(
            "# Private paths\n\n"
            "../local/notes.md\n"
            "/local/notes.md\n"
            ".internal/plan.md\n"
            "..%2Flocal/notes.md\n"
            "local%2Fnotes.md\n"
            "%2Einternal/plan.md\n"
            "..\\local\\notes.md\n"
            "..%252Flocal/notes.md\n"
            "local%252Fnotes.md\n"
            "%252Einternal/plan.md\n"
            f"{self_name}\n",
            encoding="utf-8",
        )
        pinned_readme_commit = "a" * 40
        (root / "scripts" / "visuals").mkdir(parents=True, exist_ok=True)
        (root / "scripts" / "visuals" / "readme-media.json").write_text(
            json.dumps({"commit": pinned_readme_commit}), encoding="utf-8"
        )
        (root / "README.md").write_text(
            "# tandoor\n\n"
            "![Small chart](docs/images/small.svg)\n\n"
            "*The small chart caption.*\n\n"
            '<p align="center">\n'
            '  <a href="https://example.com">\n'
            "    <picture>\n"
            '      <source media="(prefers-reduced-motion: reduce)" '
            'srcset="https://raw.githubusercontent.com/null3d-engine/tandoor/'
            f'{pinned_readme_commit}/readme-demo-still.png" />\n'
            '      <source type="image/avif" srcset="https://raw.githubusercontent.com/'
            "null3d-engine/tandoor/readme-media/readme-demo-720.avif\" />\n"
            '      <source type="image/webp" srcset="https://raw.githubusercontent.com/'
            "null3d-engine/tandoor/"
            + "b" * 40
            + '/readme-demo-wrong.webp" />\n'
            '      <img src="https://raw.githubusercontent.com/null3d-engine/'
            f'tandoor/{pinned_readme_commit}/readme-demo-960.webp" '
            'alt="Comparison clip" width="880" />\n'
            "    </picture>\n"
            "  </a>\n"
            "  <br />\n"
            "  <sub>The comparison clip caption.</sub>\n"
            "</p>\n",
            encoding="utf-8",
        )

        def entry(entry_id: str, image: str, alt: str, caption: str, pages: list[str]) -> dict:
            digest = hashlib.sha256((root / image).read_bytes()).hexdigest()
            return {
                "id": entry_id,
                "pages": pages,
                "source": "scripted",
                "command": "python3 scripts/fixture.py",
                "alt": alt,
                "caption": caption,
                "files": ["scripts/fixture.py"],
                "licence": "MIT OR Apache-2.0",
                "hash": image,
                "sha256": digest,
            }

        entries = [
            entry(
                "small",
                "docs/images/small.svg",
                "Small chart",
                "The small chart caption.",
                ["index.html#small-image", "README#tandoor"],
            ),
            entry(
                "clip",
                "docs/images/clip.svg",
                "Comparison clip",
                "The comparison clip caption.",
                ["README#tandoor"],
            ),
            entry(
                "html-alt-mismatch",
                "docs/images/clip.svg",
                "An alt that is not in the README",
                "The comparison clip caption.",
                ["README#tandoor"],
            ),
            entry(
                "big",
                "docs/images/big.svg",
                "Big chart",
                "The big chart caption.",
                ["index.html#small-image"],
            ),
            entry(
                "alt",
                "docs/images/alt.svg",
                "Expected alt",
                "Another caption.",
                ["index.html#small-image"],
            ),
            entry(
                "missing-page",
                "docs/images/small.svg",
                "Small chart",
                "The small chart caption.",
                ["missing.html#nope"],
            ),
            {
                "id": "bad-fields",
                "pages": ["index.html#small-image"],
                "source": "handmade",
                "command": "python3 nothing.py",
                "alt": "",
                "caption": "",
                "files": ["scripts/fixture.py"],
                "licence": "",
                "hash": "docs/images/small.svg",
                "sha256": hashlib.sha256(
                    (images / "small.svg").read_bytes()
                ).hexdigest(),
            },
            {
                "id": "missing-sha",
                "pages": ["index.html#small-image"],
                "source": "scripted",
                "command": "python3 scripts/fixture.py",
                "alt": "Small chart",
                "caption": "The small chart caption.",
                "files": ["scripts/fixture.py"],
                "licence": "MIT OR Apache-2.0",
                "hash": "docs/images/small.svg",
            },
            {
                "id": "bad-caption",
                "pages": ["index.html#small-image"],
                "source": "scripted",
                "command": "python3 scripts/fixture.py",
                "alt": "Small chart",
                "caption": "A caption that is not on the page.",
                "files": ["scripts/fixture.py"],
                "licence": "MIT OR Apache-2.0",
                "hash": "docs/images/small.svg",
                "sha256": hashlib.sha256(
                    (images / "small.svg").read_bytes()
                ).hexdigest(),
            },
            {
                "id": "bad-sha",
                "pages": ["index.html#small-image"],
                "source": "scripted",
                "command": "python3 scripts/fixture.py",
                "alt": "Small chart",
                "caption": "The small chart caption.",
                "files": ["scripts/fixture.py"],
                "licence": "MIT OR Apache-2.0",
                "hash": "docs/images/small.svg",
                "sha256": "0" * 64,
            },
            {
                "id": "missing-command",
                "pages": ["index.html#small-image"],
                "source": "scripted",
                "alt": "Small chart",
                "caption": "The small chart caption.",
                "files": ["scripts/fixture.py"],
                "licence": "MIT OR Apache-2.0",
                "hash": "docs/images/small.svg",
                "sha256": hashlib.sha256(
                    (images / "small.svg").read_bytes()
                ).hexdigest(),
            },
        ]
        entries[0]["files"] = [
            "scripts/fixture.py",
            "fixtures/demo/textures/",
            "fixtures/demo/model.glb",
        ]
        (images / "shots.json").write_text(json.dumps(entries), encoding="utf-8")

        registered_data_url = "data:image/svg+xml," + urllib.parse.quote(
            small, safe=""
        )
        unregistered_svg = (
            "<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'></svg>"
        )
        unregistered_data_url = "data:image/svg+xml," + urllib.parse.quote(
            unregistered_svg, safe=""
        )
        (dist / "index.html").write_text(
            '<!doctype html><html><body background="/tandoor/assets/body-bg.webp">'
            '<h1 id="tandoor">tandoor</h1>'
            '<h2 id="small-image">Small image</h2>'
            '<img src="/tandoor/assets/small.svg" alt="Small chart">'
            "<p><em>The small chart caption.</em></p>"
            '<img src="/tandoor/assets/alt.svg" alt="Different alt">'
            "<p><em>Another caption.</em></p>"
            '<img srcset="/tandoor/assets/missing.webp 1x, '
            '/tandoor/assets/small.svg 2x" alt="srcset image">'
            "<picture><source srcset=\"/tandoor/assets/missing-source.webp 1x\"></picture>"
            '<img src="/tandoor/assets/external.png" alt="external image">'
            '<a href="/tandoor/missing.html">absolute broken</a>'
            '<a href="./missing-relative.html">relative broken</a>'
            '<a href="#missing-anchor">broken anchor</a>'
            '<a href="#tandoor">valid same-page anchor</a>'
            '<a href="/tandoor/small.md">md link with no page</a>'
            '<a href="/tandoor/no-page">extensionless with no page</a>'
            '<a href="/tandoor/other.md">raw md link with a built html page</a>'
            '<a href="/tandoor/other">extensionless with a directory index</a>'
            '<a href="/tandoor/plain">extensionless with only an html file</a>'
            '<a href="/tandoor/plain.html">exact html file</a>'
            '<a href="javascript:alert(1)">wrong scheme</a>'
            '<a href="/elsewhere/page.html">outside base</a>'
            '<a href="https://example.com">external</a>'
            '<a href="mailto:someone@example.com">mail</a>'
            '<link rel="icon" href="/tandoor/assets/favicon.ico">'
            '<link rel="stylesheet" href="/tandoor/assets/style.css">'
            '<link rel="preload" as="image" '
            'imagesrcset="/tandoor/assets/preload-1x.webp 1x, '
            '/tandoor/assets/preload-2x.webp 2x">'
            '<picture><source src="/tandoor/assets/source-image.webp" type="image/webp">'
            '<img src="/tandoor/assets/small.svg" alt="fallback"></picture>'
            '<video poster="/tandoor/assets/poster.webp"></video>'
            '<input type="image" src="/tandoor/assets/input.webp" alt="input">'
            '<img lowsrc="/tandoor/assets/lowsrc.webp" alt="low">'
            '<object data="/tandoor/assets/object.webp"></object>'
            '<meta property="og:image" content="/tandoor/assets/meta.webp">'
            '<meta name="msapplication-TileImage" content="/tandoor/assets/tile.webp">'
            '<div itemprop="image" content="/tandoor/assets/itemprop.webp"></div>'
            '<div style="background-image: url(\'/tandoor/assets/style-attr.webp\')"></div>'
            '<svg><image xlink:href="/tandoor/assets/inline.webp"></image></svg>'
            "<style>"
            'body { background-image: url("/tandoor/assets/inline-style.webp"); }'
            'body { background-image: image-set(url("/tandoor/assets/image-set.webp") 1x); }'
            f'body {{ background-image: url("{unregistered_data_url}"); }}'
            "</style>"
            f'<img src="{registered_data_url}" alt="registered inline data">'
            f'<img src="{unregistered_data_url}" alt="unregistered inline data">'
            "</body></html>",
            encoding="utf-8",
        )
        (dist / "other.html").write_text("<html></html>", encoding="utf-8")
        (dist / "other" / "index.html").write_text("<html></html>", encoding="utf-8")
        (dist / "plain.html").write_text("<html></html>", encoding="utf-8")
        (assets / "small.svg").write_text(small, encoding="utf-8")
        (assets / "alt.svg").write_text(small, encoding="utf-8")
        (assets / "external.png").write_bytes(b"unregistered built image")
        for name in (
            "favicon.ico",
            "background.webp",
            "font.woff2",
            "source-image.webp",
            "poster.webp",
            "input.webp",
            "meta.webp",
            "inline.webp",
            "body-bg.webp",
            "inline-style.webp",
            "image-set.webp",
            "style-attr.webp",
            "object.webp",
            "lowsrc.webp",
            "preload-1x.webp",
            "preload-2x.webp",
            "tile.webp",
            "itemprop.webp",
        ):
            (assets / name).write_bytes(b"unregistered built image " + name.encode())
        (assets / "style.css").write_text(
            'body { background-image: url("/tandoor/assets/background.webp"); }\n'
            '@font-face { src: url("/tandoor/assets/font.woff2"); }\n',
            encoding="utf-8",
        )

        errors = run_checks(root, dist, base)
        joined = "\n".join(errors)

        expectations = {
            "a broken absolute link": ["missing.html", "does not exist"],
            "a broken relative link": ["missing-relative.html", "does not exist"],
            "a broken anchor": ["#missing-anchor", "anchor does not exist"],
            "a .md link with no page": ["small.md", "does not exist"],
            "a raw .md URL with a built html page": ["/tandoor/other.md", "does not exist"],
            "an extensionless link with no page": ["/tandoor/no-page", "does not exist"],
            "an extensionless URL with only an html file": ["/tandoor/plain", "does not exist"],
            "a wrong scheme": ["javascript:alert(1)", "javascript scheme"],
            "a link outside the base": ["/elsewhere/page.html", "outside the /tandoor/ base path"],
            "a broken srcset": ["missing.webp", "does not exist"],
            "a broken source srcset": ["missing-source.webp", "does not exist"],
            "an image without a manifest entry": ["external.png", "no manifest entry"],
            "a favicon without a manifest entry": ["favicon.ico", "no manifest entry"],
            "a CSS background without a manifest entry": ["background.webp", "no manifest entry"],
            "a source image without a manifest entry": ["source-image.webp", "no manifest entry"],
            "a poster image without a manifest entry": ["poster.webp", "no manifest entry"],
            "an input image without a manifest entry": ["input.webp", "no manifest entry"],
            "a metadata image without a manifest entry": ["meta.webp", "no manifest entry"],
            "an inline SVG image without a manifest entry": ["inline.webp", "no manifest entry"],
            "an inline style block image": ["inline-style.webp", "no manifest entry"],
            "a CSS image-set image": ["image-set.webp", "no manifest entry"],
            "a style attribute image": ["style-attr.webp", "no manifest entry"],
            "an object image": ["object.webp", "no manifest entry"],
            "a body background image": ["body-bg.webp", "no manifest entry"],
            "a lowsrc image": ["lowsrc.webp", "no manifest entry"],
            "a preload image": ["preload-1x.webp", "no manifest entry"],
            "a second preload image": ["preload-2x.webp", "no manifest entry"],
            "a metadata tile image": ["tile.webp", "no manifest entry"],
            "a microdata image": ["itemprop.webp", "no manifest entry"],
            "an unregistered image": ["extra.png", "not registered"],
            "an oversized image": ["big.svg", "1600-pixel"],
            "a relative private path": ["../local/notes.md", "local/ folder"],
            "an absolute private path": ["/local/notes.md", "local/ folder"],
            "an internal path": [".internal/plan.md", ".internal/ folder"],
            "an encoded relative private path": ["..%2Flocal/notes.md", "local/ folder"],
            "an encoded bare private path": ["local%2Fnotes.md", "local/ folder"],
            "an encoded internal path": ["%2Einternal/plan.md", ".internal/ folder"],
            "a backslash private path": ["..\\local\\notes.md", "local/ folder"],
            "a double-encoded relative private path": ["..%252Flocal/notes.md", "local/ folder"],
            "a double-encoded bare private path": ["local%252Fnotes.md", "local/ folder"],
            "a double-encoded internal path": ["%252Einternal/plan.md", ".internal/ folder"],
            "a private name in a page": ["private.md", "names a private project"],
            "a private name in a manifest source": [
                "scripts/fixture.py",
                "names a private project",
            ],
            "a private name in a manifest directory": [
                "fixtures/demo/textures/notes.md",
                "names a private project",
            ],
            "a private name in a manifest binary": [
                "fixtures/demo/model.glb",
                "binary data names a private project",
            ],
            "a missing manifest page": ["missing.html#nope", "does not exist"],
            "a manifest alt mismatch": ["Expected alt", "no image with the alt"],
            "a manifest alt mismatch in an HTML picture": [
                "An alt that is not in the README",
                "no image with the alt",
            ],
            "a mutable readme-media URL": [
                "readme-media/readme-demo-720.avif",
                "mutable readme-media URL",
            ],
            "a readme-media URL at the wrong commit": [
                "readme-demo-wrong.webp",
                "use the commit",
            ],
            "a manifest caption mismatch": ["does not show the manifest caption"],
            "a public-folder image": ["public.svg", "public folder"],
            "a missing alt": ["has no alt"],
            "a missing caption": ["has no caption"],
            "a missing licence": ["has no licence"],
            "a wrong source": ["source must be scripted"],
            "a command with no script": ["command does not name its script"],
            "a missing sha256": ["is missing sha256"],
            "a wrong sha256": ["sha256 does not match"],
            "a missing command": ["is missing command"],
        }
        missing = [
            name
            for name, needles in expectations.items()
            if not all(needle in joined for needle in needles)
        ]
        if missing:
            raise SystemExit(
                "check_docs self-test failed to catch " + ", ".join(missing)
            )

        if any("Comparison clip" in error for error in errors):
            raise SystemExit(
                "check_docs self-test failed to accept an HTML picture image "
                "on a Markdown page"
            )

        data_errors = joined.count("inline data image has no manifest entry")
        if data_errors != 2:
            raise SystemExit(
                "check_docs self-test expected two unregistered inline data "
                f"images, found {data_errors}"
            )

        for valid in (
            "/tandoor/other",
            "/tandoor/plain.html",
            "/tandoor/assets/small.svg",
            "#tandoor",
            "example.com",
            "mailto:someone@example.com",
        ):
            marker = f"links to {valid},"
            if marker in joined:
                raise SystemExit(
                    f"check_docs self-test rejected a valid reference: {valid}"
                )
        if "font.woff2" in joined:
            raise SystemExit(
                "check_docs self-test treated a font as an image"
            )
        if "shots.json entry 0" in joined:
            raise SystemExit(
                "check_docs self-test rejected the valid manifest entry"
            )

        (root / ".github" / "workflows" / "ci.yml").unlink()
        fail_closed = check_privacy(root, ["scripts/fixture.py"])
        if not any("privacy deny list" in error for error in fail_closed):
            raise SystemExit(
                "check_docs self-test did not fail closed without the deny list"
            )
        (root / ".github" / "workflows" / "ci.yml").write_text(
            workflow_text, encoding="utf-8"
        )
        (root / "scripts" / "check_privacy.py").unlink()
        missing_guard = check_privacy(root, ["scripts/fixture.py"])
        if not any(
            "cannot read scripts/check_privacy.py" in error
            for error in missing_guard
        ):
            raise SystemExit(
                "check_docs self-test did not fail closed without the privacy guard"
            )
        (root / "scripts" / "check_privacy.py").write_text(
            "#!/usr/bin/env python3\n\nDENIED = set()\n", encoding="utf-8"
        )
        empty_guard = check_privacy(root, ["scripts/fixture.py"])
        if not any("has no hashes" in error for error in empty_guard):
            raise SystemExit(
                "check_docs self-test did not fail closed without deny-list hashes"
            )

        site = root / "site"
        site_demo = site / "public" / "demo"
        site_demo.mkdir(parents=True, exist_ok=True)
        (dist / "demo").mkdir(parents=True, exist_ok=True)
        (root / "package.json").write_text(
            json.dumps(
                {
                    "dependencies": {
                        "@null3d/engine": "0.2.11",
                        "@null3d/controls": "0.2.11",
                    },
                    "devDependencies": {"@null3d/vite-plugin": "0.2.11"},
                }
            ),
            encoding="utf-8",
        )
        (root / "scripts" / "site_assets.py").write_text(
            "# The site asset script for the checker self-test.\n",
            encoding="utf-8",
        )
        base_description = {
            "scene": {"file": "../demo-room.glb"},
            "pages": [{"name": "demo", "width": 2048, "height": 2048}],
            "lights": [{"name": "sun"}, {"name": "key"}],
            "groups": [{"name": "daylight"}, {"name": "room"}],
            "settings": {"samples": 1},
        }
        base_file = root / "fixtures" / "demo" / "site-base.bake.json"
        base_file.write_text(json.dumps(base_description), encoding="utf-8")
        applied = json.loads(json.dumps(base_description))
        applied["scene"]["file"] = "demo-room.glb"
        applied["pages"][0]["width"] = 2
        applied["pages"][0]["height"] = 2
        applied_text = json.dumps(applied, indent="\t") + "\n"
        (site_demo / "site.bake.json").write_text(applied_text, encoding="utf-8")
        night = json.loads(json.dumps(base_description))
        night["scene"]["file"] = "demo-room.glb"
        night["pages"][0]["width"] = 1
        night["pages"][0]["height"] = 1
        night["lights"] = [
            light for light in night["lights"] if light["name"] != "sun"
        ]
        night["groups"] = [
            group for group in night["groups"] if group["name"] != "daylight"
        ]
        night_note = "The night page clears the self-test chart margin."
        night["nightPageNote"] = night_note
        night_text = json.dumps(night, indent="\t") + "\n"
        (site_demo / "site-night.bake.json").write_text(
            night_text, encoding="utf-8"
        )
        metadata = {
            "format": "null3d.baked-light",
            "version": 2,
            "kind": "light-map",
            "width": 2,
            "height": 2,
            "encoding": "rgb8",
            "radianceFile": "light-map-radiance.bin",
        }
        night_metadata = {
            "format": "null3d.baked-light",
            "version": 2,
            "kind": "light-map",
            "width": 1,
            "height": 1,
            "encoding": "rgb8",
            "radianceFile": "light-map-night-radiance.bin",
        }
        demo_config = {
            "scene": "demo-room.glb",
            "lightMap": "light-map.json",
            "nightLightMap": "light-map-night.json",
            "uvSet": 1,
            "lightMapIntensity": 3.14,
            "look": {
                "day": {
                    "background": "#ffffff",
                    "environment": 1,
                    "exposure": 1.05,
                },
                "night": {
                    "background": "#000000",
                    "environment": 0.3,
                    "exposure": 1.15,
                },
            },
            "litMaterials": ["oak"],
            "lightNames": ["key"],
            "camera": {"position": [0, 0, 0], "target": [0, 0, 1]},
        }
        site_files = {
            "demo-room.glb": b"demo scene",
            "light-map.json": json.dumps(metadata).encode(),
            "light-map-radiance.bin": bytes(2 * 2 * 3),
            "light-map-night.json": json.dumps(night_metadata).encode(),
            "light-map-night-radiance.bin": bytes(1 * 1 * 3),
            "demo.json": json.dumps(demo_config).encode(),
            "still.webp": b"still",
        }
        for name, content in site_files.items():
            (site_demo / name).write_bytes(content)
            (dist / "demo" / name).write_bytes(content)
        (dist / "demo" / "site.bake.json").write_text(
            applied_text, encoding="utf-8"
        )
        (dist / "demo" / "site-night.bake.json").write_text(
            night_text, encoding="utf-8"
        )

        def site_file_entry(name: str, url: str) -> dict:
            content = (site_demo / name).read_bytes()
            return {
                "path": f"site/public/demo/{name}",
                "url": url,
                "bytes": len(content),
                "sha256": hashlib.sha256(content).hexdigest(),
            }

        site_entries = [
            site_file_entry("demo-room.glb", "demo/demo-room.glb"),
            site_file_entry("light-map.json", "demo/light-map.json"),
            site_file_entry(
                "light-map-radiance.bin", "demo/light-map-radiance.bin"
            ),
            site_file_entry(
                "light-map-night.json", "demo/light-map-night.json"
            ),
            site_file_entry(
                "light-map-night-radiance.bin",
                "demo/light-map-night-radiance.bin",
            ),
            site_file_entry("demo.json", "demo/demo.json"),
            site_file_entry("site.bake.json", "demo/site.bake.json"),
            site_file_entry("site-night.bake.json", "demo/site-night.bake.json"),
            site_file_entry("still.webp", "demo/still.webp"),
        ]
        site_manifest = {
            "source": "scripted",
            "script": "scripts/site_assets.py",
            "buildCommand": "cargo build --release -p tandoor-cli",
            "bakeCommand": "tandoor bake",
            "nightBakeCommand": "tandoor bake --night",
            "encodeCommand": "npx @null3d/cli@0.2.11 assets lightmap encode",
            "nightEncodeCommand": "npx @null3d/cli@0.2.11 assets lightmap encode --night",
            "cliVersion": "0.2.11",
            "engineVersion": "0.2.11",
            "baseBakeDescription": "fixtures/demo/site-base.bake.json",
            "baseBakeDescriptionSha256": hashlib.sha256(
                base_file.read_bytes()
            ).hexdigest(),
            "derivedBakeDescription": {
                "path": "site/public/demo/site.bake.json",
                "sha256": hashlib.sha256(applied_text.encode()).hexdigest(),
                "pageSide": 2,
            },
            "nightDerivedBakeDescription": {
                "path": "site/public/demo/site-night.bake.json",
                "sha256": hashlib.sha256(night_text.encode()).hexdigest(),
                "pageSide": 1,
                "removedLights": ["sun"],
                "removedGroups": ["daylight"],
            },
            "pageSide": 2,
            "nightPageSide": 1,
            "nightPageNote": night_note,
            "settings": {"samples": 1},
            "budget": {"totalBytes": 4096, "fileBytes": 4096},
            "files": site_entries,
        }
        site_manifest["totalBytes"] = sum(
            entry["bytes"] for entry in site_entries
        )
        manifest_file = site / "assets.json"
        manifest_file.write_text(json.dumps(site_manifest), encoding="utf-8")
        site_errors = check_site_assets(root, dist)
        if site_errors:
            raise SystemExit(
                "check_docs self-test rejected the valid site assets: "
                + "; ".join(site_errors)
            )

        (dist / "site.html").write_text(
            '<img src="/tandoor/demo/still.webp" alt="site still">'
            '<img src="/tandoor/demo/stray.webp" alt="stray site image">',
            encoding="utf-8",
        )
        (dist / "demo" / "stray.webp").write_bytes(b"stray site image")
        site_page_errors = "\n".join(run_checks(root, dist, base))
        if "demo/still.webp has no manifest entry" in site_page_errors:
            raise SystemExit(
                "check_docs self-test rejected an image its site manifest registers"
            )
        if "demo/stray.webp has no manifest entry" not in site_page_errors:
            raise SystemExit(
                "check_docs self-test did not catch an unregistered site image"
            )

        (site_demo / "site.bake.json").write_text(
            applied_text + " ", encoding="utf-8"
        )
        site_errors = check_site_assets(root, dist)
        if not any(
            "does not match its recorded sha256" in error for error in site_errors
        ):
            raise SystemExit(
                "check_docs self-test did not catch a changed derived description"
            )

        (site_demo / "site.bake.json").write_text(applied_text, encoding="utf-8")
        kept = json.loads(json.dumps(base_description))
        kept["scene"]["file"] = "demo-room.glb"
        kept["pages"][0]["width"] = 1
        kept["pages"][0]["height"] = 1
        kept["groups"] = [
            group for group in kept["groups"] if group["name"] != "daylight"
        ]
        kept["nightPageNote"] = night_note
        kept_text = json.dumps(kept, indent="\t") + "\n"
        (site_demo / "site-night.bake.json").write_text(
            kept_text, encoding="utf-8"
        )
        (dist / "demo" / "site-night.bake.json").write_text(
            kept_text, encoding="utf-8"
        )
        night_entry = next(
            entry
            for entry in site_manifest["files"]
            if entry["url"].endswith("/site-night.bake.json")
        )
        night_entry["bytes"] = len(kept_text.encode())
        night_entry["sha256"] = hashlib.sha256(kept_text.encode()).hexdigest()
        site_manifest["nightDerivedBakeDescription"]["sha256"] = hashlib.sha256(
            kept_text.encode()
        ).hexdigest()
        site_manifest["totalBytes"] = sum(
            entry["bytes"] for entry in site_manifest["files"]
        )
        manifest_file.write_text(json.dumps(site_manifest), encoding="utf-8")
        site_errors = check_site_assets(root, dist)
        if not any("removed lights" in error for error in site_errors):
            raise SystemExit(
                "check_docs self-test did not catch a night description that "
                "keeps the daylight"
            )

        (site_demo / "site-night.bake.json").write_text(
            night_text, encoding="utf-8"
        )
        (dist / "demo" / "site-night.bake.json").write_text(
            night_text, encoding="utf-8"
        )
        night_entry["bytes"] = len(night_text.encode())
        night_entry["sha256"] = hashlib.sha256(night_text.encode()).hexdigest()
        site_manifest["nightDerivedBakeDescription"]["sha256"] = hashlib.sha256(
            night_text.encode()
        ).hexdigest()
        site_manifest["totalBytes"] = sum(
            entry["bytes"] for entry in site_manifest["files"]
        )
        payload_entry = next(
            entry
            for entry in site_manifest["files"]
            if entry["url"] == "demo/light-map-radiance.bin"
        )
        payload_entry["sha256"] = "0" * 64
        manifest_file.write_text(json.dumps(site_manifest), encoding="utf-8")
        site_errors = check_site_assets(root, dist)
        if not any("sha256 does not match" in error for error in site_errors):
            raise SystemExit(
                "check_docs self-test did not catch a site asset hash"
            )

        # The night may be its own committed description instead of the day
        # description with its daylight group removed.
        payload_entry["sha256"] = hashlib.sha256(
            (site_demo / "light-map-radiance.bin").read_bytes()
        ).hexdigest()
        night_source = json.loads(json.dumps(base_description))
        night_source["lights"] = [
            light for light in night_source["lights"] if light.get("name") != "sun"
        ]
        night_source["groups"] = [
            group for group in night_source["groups"] if group.get("name") != "daylight"
        ]
        night_source.pop("nightPageNote", None)
        night_source_path = root / "fixtures" / "demo" / "site-night-source.bake.json"
        night_source_path.write_text(json.dumps(night_source), encoding="utf-8")
        night_applied = json.loads(json.dumps(night_source))
        night_applied["scene"]["file"] = "demo-room.glb"
        night_applied["pages"][0]["width"] = 1
        night_applied["pages"][0]["height"] = 1
        night_applied["nightPageNote"] = night_note
        night_applied_text = json.dumps(night_applied, indent="\t") + "\n"
        (site_demo / "site-night.bake.json").write_text(
            night_applied_text, encoding="utf-8"
        )
        (dist / "demo" / "site-night.bake.json").write_text(
            night_applied_text, encoding="utf-8"
        )
        night_entry["bytes"] = len(night_applied_text.encode())
        night_entry["sha256"] = hashlib.sha256(night_applied_text.encode()).hexdigest()
        site_manifest["nightBakeDescription"] = (
            "fixtures/demo/site-night-source.bake.json"
        )
        site_manifest["nightBakeDescriptionSha256"] = hashlib.sha256(
            night_source_path.read_bytes()
        ).hexdigest()
        site_manifest["nightDerivedBakeDescription"] = {
            "path": "site/public/demo/site-night.bake.json",
            "sha256": hashlib.sha256(night_applied_text.encode()).hexdigest(),
            "pageSide": 1,
        }
        site_manifest["totalBytes"] = sum(
            entry["bytes"] for entry in site_manifest["files"]
        )
        manifest_file.write_text(json.dumps(site_manifest), encoding="utf-8")
        site_errors = check_site_assets(root, dist)
        if site_errors:
            raise SystemExit(
                "check_docs self-test rejected a committed night description: "
                + "; ".join(site_errors)
            )
        site_manifest["nightBakeDescriptionSha256"] = "0" * 64
        manifest_file.write_text(json.dumps(site_manifest), encoding="utf-8")
        site_errors = check_site_assets(root, dist)
        if not any(
            "site-night-source.bake.json does not match its recorded sha256" in error
            for error in site_errors
        ):
            raise SystemExit(
                "check_docs self-test did not catch a night description hash"
            )

    print("check_docs self-test passed")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="repository root",
    )
    parser.add_argument(
        "--dist",
        type=Path,
        default=None,
        help="built site to check (default: docs/.vitepress/dist)",
    )
    parser.add_argument("--base", default=None, help="site base path (default: from the config)")
    parser.add_argument("--self-test", action="store_true", help="prove the checks catch faults")
    args = parser.parse_args()

    if args.self_test:
        self_test()
        return

    root = args.root.resolve()
    dist = (args.dist or root / "docs" / ".vitepress" / "dist").resolve()
    base = args.base or configured_base(root)
    errors = run_checks(root, dist, base)
    if errors:
        for error in errors:
            print(f"error: {error}", file=sys.stderr)
        raise SystemExit(1)
    print(f"checked {dist.relative_to(root)}: links, images, pages and privacy pass")


if __name__ == "__main__":
    main()

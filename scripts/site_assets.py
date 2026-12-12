#!/usr/bin/env python3
"""Build the demo site's generated assets.

The live page needs three files that the repository does not author by hand: a
baked light map, a page configuration, and a still picture for a browser without
the live scene. This script makes them, and it copies the demo scene and the map
into the site's static folder.

The site bakes the committed description's settings without a change. Its page
side is 1024 rather than the fixture's 2048, so the map and the scene stay within
the demo's delivery budget; every other page, light and setting comes from the
committed file.

Run ``--bake`` on a machine with a GPU to trace the scene and encode the map.
The committed outputs then let a machine without a GPU build the site:

    python3 scripts/site_assets.py --bake   # bakes, encodes and copies
    python3 scripts/site_assets.py          # copies the committed outputs

The encoded map is made only through the pinned Null3D encoder. No engine code
or game asset is part of this repository.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

CLI_VERSION = "0.2.10"
ENGINE_VERSION = "0.2.10"
PAGE_SIDE = 1024
ENCODING = "rgb8"
PERCENTILE = 99.9
TARGET = 0.9
UV_SET = 1
# The demo's radiance holds irradiance divided by pi, as D-0015 states. The
# engine multiplies by 1/pi, so the material carries the missing pi.
LIGHT_MAP_INTENSITY = 3.141592653589793
TOTAL_BUDGET = 10 * 1024 * 1024
FILE_BUDGET = 8 * 1024 * 1024
CAMERA = {
    "position": [2.3, 1.75, 1.5],
    "target": [0.0, 0.9, -0.55],
    "fov": 62,
}
STILL_SOURCE = "docs/images/index/hero.webp"

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "fixtures" / "demo"
DESCRIPTION = FIXTURE / "demo-room.bake.json"
SCENE = FIXTURE / "demo-room.glb"
PUBLIC = ROOT / "site" / "public" / "demo"
MANIFEST = ROOT / "site" / "assets.json"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def json_text(data: object) -> str:
    return json.dumps(data, indent="\t") + "\n"


def write_json(path: Path, data: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json_text(data), encoding="utf-8")


def glb_json(path: Path) -> dict:
    raw = path.read_bytes()
    magic, version, length = struct.unpack("<III", raw[:12])
    if magic != 0x46546C67 or version != 2:
        raise SystemExit(f"{path} is not a glTF 2.0 binary file")
    offset = 12
    while offset < length:
        size, kind = struct.unpack("<II", raw[offset : offset + 8])
        offset += 8
        if kind == 0x4E4F534A:
            return json.loads(raw[offset : offset + size])
        offset += size
    raise SystemExit(f"{path} has no JSON chunk")


def material_names(model: dict, node_names: list[str], role: str) -> set[str]:
    nodes = model.get("nodes", [])
    meshes = model.get("meshes", [])
    materials = model.get("materials", [])
    found: set[str] = set()
    for name in node_names:
        node = next((item for item in nodes if item.get("name") == name), None)
        if node is None:
            raise SystemExit(f"the bake description names {name!r}, but the scene has no such node")
        if "mesh" not in node:
            raise SystemExit(f"the {role} node {name!r} has no mesh")
        for primitive in meshes[node["mesh"]]["primitives"]:
            index = primitive.get("material")
            if index is None:
                continue
            found.add(materials[index].get("name") or f"material_{index}")
    return found


def derive_description() -> tuple[dict, dict]:
    description = json.loads(DESCRIPTION.read_text(encoding="utf-8"))
    pages = description.get("pages", [])
    if len(pages) != 1:
        raise SystemExit("the demo description must hold one page")
    page = pages[0]
    if page.get("name") != "demo":
        raise SystemExit("the demo description's page must be named demo")
    settings = description["settings"]

    site_description = json.loads(json.dumps(description))
    site_description["scene"]["file"] = "demo-room.glb"
    site_description["pages"][0]["width"] = PAGE_SIDE
    site_description["pages"][0]["height"] = PAGE_SIDE
    if site_description["settings"] != settings:
        raise SystemExit("the site settings differ from the committed settings")
    return description, site_description


def page_config(description: dict, model: dict) -> dict:
    page = description["pages"][0]
    targets = page.get("targets", [])
    blockers = page.get("blockers", [])
    target_materials = material_names(model, targets, "target")
    blocker_materials = material_names(model, blockers, "blocker")
    shared = target_materials & blocker_materials
    if shared:
        raise SystemExit(
            "one material draws both a target and a blocker: " + ", ".join(sorted(shared))
        )
    return {
        "scene": "demo-room.glb",
        "lightMap": "light-map.json",
        "uvSet": UV_SET,
        "lightMapIntensity": LIGHT_MAP_INTENSITY,
        "litMaterials": sorted(target_materials),
        "lightNames": sorted(light["name"] for light in description.get("lights", [])),
        "camera": CAMERA,
    }


def external_textures(model: dict) -> list[str]:
    return [
        image["uri"]
        for image in model.get("images", [])
        if "uri" in image and not image["uri"].startswith("data:")
    ]


def run(command: list[str], cwd: Path | None = None) -> None:
    print("+ " + " ".join(command))
    subprocess.run(command, cwd=cwd, check=True)


def bake_and_encode(description: dict, site_description: dict) -> None:
    binary = ROOT / "target" / "release" / "tandoor"
    run(["cargo", "build", "--release", "-p", "tandoor-cli"], cwd=ROOT)
    if not binary.is_file():
        raise SystemExit(f"the bake binary is missing: {binary}")

    with tempfile.TemporaryDirectory(prefix="tandoor-site-") as temporary:
        scratch = Path(temporary)
        shutil.copy2(SCENE, scratch / "demo-room.glb")
        write_json(scratch / "site.bake.json", site_description)
        run(
            [
                str(binary),
                "bake",
                "demo-room.glb",
                "site.bake.json",
                "--out",
                "bake",
                "--force",
            ],
            cwd=scratch,
        )

        radiance = scratch / "bake" / "demo.exr"
        if not radiance.is_file():
            raise SystemExit(f"the bake wrote no radiance file at {radiance}")
        encoded = scratch / "out" / "light-map.json"
        encoded.parent.mkdir(parents=True, exist_ok=True)
        run(
            [
                "npx",
                "--yes",
                f"@null3d/cli@{CLI_VERSION}",
                "assets",
                "lightmap",
                "encode",
                "bake/demo.exr",
                "out/light-map.json",
                "--gltf",
                "demo-room.glb",
                "--uv",
                str(UV_SET),
                "--encoding",
                ENCODING,
                "--percentile",
                str(PERCENTILE),
                "--target",
                str(TARGET),
                "--radiance-file",
                "light-map-radiance.bin",
            ],
            cwd=scratch,
        )

        metadata = json.loads(encoded.read_text(encoding="utf-8"))
        if metadata.get("format") != "null3d.baked-light" or metadata.get("version") != 2:
            raise SystemExit("the encoder wrote a file that is not a version 2 light map")
        if CLI_VERSION not in metadata.get("generator", ""):
            raise SystemExit(
                f"the encoder did not name the pinned version: {metadata.get('generator')!r}"
            )
        if metadata.get("width") != PAGE_SIDE or metadata.get("height") != PAGE_SIDE:
            raise SystemExit("the encoded map has the wrong size")
        payload = encoded.with_name(metadata["radianceFile"])
        if not payload.is_file():
            raise SystemExit(f"the encoder wrote no payload at {payload}")

        PUBLIC.mkdir(parents=True, exist_ok=True)
        shutil.copy2(encoded, PUBLIC / "light-map.json")
        shutil.copy2(payload, PUBLIC / "light-map-radiance.bin")


def copy_textures(external: list[str]) -> None:
    for uri in external:
        source = FIXTURE / uri
        if not source.is_file():
            raise SystemExit(f"the scene names a missing texture: {uri}")
        target = PUBLIC / uri
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)


def copy_assets(
    config: dict, site_description: dict, external: list[str]
) -> None:
    PUBLIC.mkdir(parents=True, exist_ok=True)
    shutil.copy2(SCENE, PUBLIC / "demo-room.glb")
    write_json(PUBLIC / "site.bake.json", site_description)
    copy_textures(external)
    still = ROOT / STILL_SOURCE
    if not still.is_file():
        raise SystemExit(f"the still picture is missing: {STILL_SOURCE}")
    shutil.copy2(still, PUBLIC / "still.webp")
    write_json(PUBLIC / "demo.json", config)


def refresh_still() -> None:
    """Record the still's bytes and hash after the copy, without a new bake."""
    data = json.loads(MANIFEST.read_text(encoding="utf-8"))
    still = PUBLIC / "still.webp"
    for entry in data["files"]:
        if entry["url"].endswith("/still.webp"):
            entry["bytes"] = still.stat().st_size
            entry["sha256"] = sha256(still)
            break
    else:
        raise SystemExit("site/assets.json names no still picture")
    data["totalBytes"] = sum(entry["bytes"] for entry in data["files"])
    write_json(MANIFEST, data)


def manifest(
    description: dict,
    site_description: dict,
    config: dict,
    model: dict,
    external: list[str],
) -> dict:
    metadata_path = PUBLIC / "light-map.json"
    metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
    payload_path = metadata_path.with_name(metadata["radianceFile"])
    if not payload_path.is_file():
        raise SystemExit(
            f"{metadata['radianceFile']} is missing; run scripts/site_assets.py --bake"
        )
    source_textures = sorted((FIXTURE / "textures").glob("*"))
    textures = [
        {
            "path": str(path.relative_to(ROOT)),
            "bytes": path.stat().st_size,
            "sha256": sha256(path),
        }
        for path in source_textures
        if path.is_file()
    ]
    file_pairs = [
        (SCENE, "demo/demo-room.glb"),
        (metadata_path, "demo/light-map.json"),
        (payload_path, "demo/light-map-radiance.bin"),
        (PUBLIC / "demo.json", "demo/demo.json"),
        (PUBLIC / "site.bake.json", "demo/site.bake.json"),
        (PUBLIC / "still.webp", "demo/still.webp"),
    ]
    file_pairs.extend((PUBLIC / uri, f"demo/{uri}") for uri in external)
    files = []
    for source, url in file_pairs:
        files.append(
            {
                "path": str(source.relative_to(ROOT)),
                "url": url,
                "bytes": source.stat().st_size,
                "sha256": sha256(source),
            }
        )
    total = sum(entry["bytes"] for entry in files)
    if total > TOTAL_BUDGET:
        raise SystemExit(
            f"the demo payload is {total:,} bytes, over the {TOTAL_BUDGET:,}-byte budget"
        )
    for entry in files:
        if entry["bytes"] > FILE_BUDGET:
            raise SystemExit(
                f"{entry['path']} is {entry['bytes']:,} bytes, over the {FILE_BUDGET:,}-byte budget"
            )
    return {
        "source": "scripted",
        "script": "scripts/site_assets.py",
        "buildCommand": "cargo build --release -p tandoor-cli",
        "bakeCommand": (
            "target/release/tandoor bake <scratch>/demo-room.glb "
            "<scratch>/site.bake.json --out <scratch>/bake --force"
        ),
        "encodeCommand": (
            f"npx --yes @null3d/cli@{CLI_VERSION} assets lightmap encode "
            "bake/demo.exr out/light-map.json --gltf demo-room.glb "
            f"--uv {UV_SET} --encoding {ENCODING} --percentile {PERCENTILE} "
            f"--target {TARGET} --radiance-file light-map-radiance.bin"
        ),
        "tandoorCommit": subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=ROOT,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip(),
        "tandoorBinarySha256": sha256(ROOT / "target" / "release" / "tandoor"),
        "cliVersion": CLI_VERSION,
        "engineVersion": ENGINE_VERSION,
        "baseBakeDescription": str(DESCRIPTION.relative_to(ROOT)),
        "baseBakeDescriptionSha256": sha256(DESCRIPTION),
        "derivedBakeDescription": {
            "path": "site/public/demo/site.bake.json",
            "sha256": sha256(PUBLIC / "site.bake.json"),
            "pageSide": PAGE_SIDE,
        },
        "pageSide": PAGE_SIDE,
        "settings": description["settings"],
        "encoding": ENCODING,
        "uvSet": UV_SET,
        "texturesInsideScene": not external_textures(model),
        "textures": textures,
        "budget": {"totalBytes": TOTAL_BUDGET, "fileBytes": FILE_BUDGET},
        "files": files,
        "totalBytes": total,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--bake",
        action="store_true",
        help="trace the scene, encode the map, and then copy the assets",
    )
    args = parser.parse_args()

    description, site_description = derive_description()
    model = glb_json(SCENE)
    external = external_textures(model)
    config = page_config(description, model)

    if not args.bake:
        copy_assets(config, site_description, external)
        if not MANIFEST.is_file():
            raise SystemExit("site/assets.json is missing; run --bake")
        refresh_still()
        data = json.loads(MANIFEST.read_text(encoding="utf-8"))
        print(
            f"copied {len(data['files'])} site files, {data['totalBytes']:,} bytes "
            f"of a {data['budget']['totalBytes']:,}-byte budget"
        )
        return

    write_json(PUBLIC / "demo.json", config)
    bake_and_encode(description, site_description)
    copy_assets(config, site_description, external)
    data = manifest(description, site_description, config, model, external)
    write_json(MANIFEST, data)
    print(
        f"wrote {len(data['files'])} site files, {data['totalBytes']:,} bytes "
        f"of a {TOTAL_BUDGET:,}-byte budget"
    )
    for entry in data["files"]:
        print(f"  {entry['bytes']:>10,}  {entry['url']}")


if __name__ == "__main__":
    main()

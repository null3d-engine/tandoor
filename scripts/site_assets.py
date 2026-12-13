#!/usr/bin/env python3
"""Build the demo site's generated assets.

The live page needs files that the repository does not author by hand: a day
light map, a night light map, a page configuration, and a still picture for a
browser without the live scene. This script makes them, and it copies the home
scene and the maps into the site's static folder.

The site bakes the committed description's settings without a change. The day
page side is 960 and the night page side is 896, rather than the fixture's
2048, so the maps and the scene stay within the demo's delivery budget; every
other page, light and setting comes from the committed file. The night
description is the committed description with its daylight group and lights
removed and every interior lamp kept.

Run ``--bake`` on a machine with a GPU to trace the scene and encode the map.
The committed outputs then let a machine without a GPU build the site:

    python3 scripts/site_assets.py --bake   # bakes, encodes and copies
    python3 scripts/site_assets.py          # copies the committed outputs

The still picture comes from scripts/visuals/render_home.py; this script
checks that it is present and records it in the manifest.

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

CLI_VERSION = "0.2.11"
ENGINE_VERSION = "0.2.11"
# The day page holds the scene, both maps and the still within the delivery
# budget.
PAGE_SIDE = 960
# A smaller night page packs the same charts closer than the bake's required
# margin, so this side is the least that clears its audit and fits the budget.
NIGHT_PAGE_SIDE = 896
NIGHT_PAGE_NOTE = (
    "The night page clears the bake's 8-texel chart margin; a smaller page "
    "packs the same charts closer than the margin allows."
)
# The night bake keeps every interior lamp and removes the scene's daylight group.
NIGHT_REMOVED_GROUP = "daylight"
ENCODING = "rgb8"
PERCENTILE = 99.9
TARGET = 0.9
# The explicit radiance span of each map. The day map clips its brightest sun
# patch so the interior keeps the byte range; the night map's peak is low, so a
# percentile choice would give the interior only a handful of codes.
DAY_SCALE = 8.0
NIGHT_SCALE = 4.0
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

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "fixtures" / "home"
DESCRIPTION = FIXTURE / "home-room.bake.json"
SCENE = FIXTURE / "home-room.glb"
SCENE_NAME = "home-room.glb"
PUBLIC = ROOT / "site" / "public" / "demo"
STILL = PUBLIC / "still.webp"
BRAND = ROOT / "site" / "public" / "brand"
MANIFEST = ROOT / "site" / "assets.json"
STILL_COMMAND = (
    "blender --background --python scripts/visuals/render_home.py -- "
    "fixtures/home/home-room.glb <scratch>/still.png && "
    "cwebp -q 88 <scratch>/still.png -o site/public/demo/still.webp"
)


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


def derived_description(
    description: dict, page_side: int, note: str | None = None
) -> dict:
    """Copy the committed description with the delivery page side and scene name."""
    site_description = json.loads(json.dumps(description))
    site_description["scene"]["file"] = SCENE_NAME
    site_description["pages"][0]["width"] = page_side
    site_description["pages"][0]["height"] = page_side
    if note:
        site_description["nightPageNote"] = note
    if site_description["settings"] != description["settings"]:
        raise SystemExit("the site settings differ from the committed settings")
    return site_description


def derive_description() -> tuple[dict, dict, dict, list[str], list[str]]:
    description = json.loads(DESCRIPTION.read_text(encoding="utf-8"))
    pages = description.get("pages", [])
    if len(pages) != 1:
        raise SystemExit("the demo description must hold one page")
    page = pages[0]
    if page.get("name") != "demo":
        raise SystemExit("the demo description's page must be named demo")

    site_description = derived_description(description, PAGE_SIDE)
    night_description = derived_description(
        description, NIGHT_PAGE_SIDE, NIGHT_PAGE_NOTE
    )
    removed = [
        light["name"]
        for light in night_description.get("lights", [])
        if light.get("group") == NIGHT_REMOVED_GROUP
    ]
    if not removed:
        raise SystemExit(
            f"the night bake removes no light in the {NIGHT_REMOVED_GROUP!r} group"
        )
    night_description["lights"] = [
        light
        for light in night_description.get("lights", [])
        if light.get("group") != NIGHT_REMOVED_GROUP
    ]
    groups = night_description.get("groups", [])
    removed_groups = [
        group["name"]
        for group in groups
        if group.get("name") == NIGHT_REMOVED_GROUP
    ]
    night_description["groups"] = [
        group for group in groups if group.get("name") != NIGHT_REMOVED_GROUP
    ]
    return (
        description,
        site_description,
        night_description,
        removed,
        removed_groups,
    )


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
        "scene": SCENE_NAME,
        "lightMap": "light-map.json",
        "nightLightMap": "light-map-night.json",
        "uvSet": UV_SET,
        "lightMapIntensity": LIGHT_MAP_INTENSITY,
        "look": {
            "day": {"background": "#8ec5f0", "environment": 1, "exposure": 1.05},
            "night": {"background": "#0a1220", "environment": 0.12, "exposure": 0.8},
        },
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


def encode_map(
    scratch: Path,
    radiance: str,
    output: str,
    payload_name: str,
    side: int,
    scale: float,
) -> tuple[Path, Path]:
    """Encode one baked radiance file and check the metadata it writes."""
    encoded = scratch / "out" / output
    encoded.parent.mkdir(parents=True, exist_ok=True)
    run(
        [
            "npx",
            "--yes",
            f"@null3d/cli@{CLI_VERSION}",
            "assets",
            "lightmap",
            "encode",
            radiance,
            f"out/{output}",
            "--gltf",
            SCENE_NAME,
            "--uv",
            str(UV_SET),
            "--encoding",
            ENCODING,
            "--percentile",
            str(PERCENTILE),
            "--target",
            str(TARGET),
            "--scale",
            f"{scale:g}",
            "--radiance-file",
            payload_name,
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
    if metadata.get("width") != side or metadata.get("height") != side:
        raise SystemExit(f"the encoded map {output} has the wrong size")
    if float(metadata.get("scale", 0)) != scale:
        raise SystemExit(
            f"the encoded map {output} has scale {metadata.get('scale')!r}, not {scale:g}"
        )
    payload = encoded.with_name(metadata["radianceFile"])
    if not payload.is_file():
        raise SystemExit(f"the encoder wrote no payload at {payload}")
    return encoded, payload


def bake_and_encode(
    site_description: dict, night_description: dict, software: bool
) -> None:
    binary = ROOT / "target" / "release" / "tandoor"
    run(["cargo", "build", "--release", "-p", "tandoor-cli"], cwd=ROOT)
    if not binary.is_file():
        raise SystemExit(f"the bake binary is missing: {binary}")

    flags = ["--software"] if software else []
    with tempfile.TemporaryDirectory(prefix="tandoor-site-") as temporary:
        scratch = Path(temporary)
        shutil.copy2(SCENE, scratch / SCENE_NAME)
        write_json(scratch / "site.bake.json", site_description)
        write_json(scratch / "site-night.bake.json", night_description)

        run(
            [
                str(binary),
                "bake",
                SCENE_NAME,
                "site.bake.json",
                "--out",
                "bake",
                "--force",
                *flags,
            ],
            cwd=scratch,
        )
        run(
            [
                str(binary),
                "bake",
                SCENE_NAME,
                "site-night.bake.json",
                "--out",
                "bake-night",
                "--force",
                *flags,
            ],
            cwd=scratch,
        )

        day_radiance = scratch / "bake" / "demo.exr"
        night_radiance = scratch / "bake-night" / "demo.exr"
        for radiance in (day_radiance, night_radiance):
            if not radiance.is_file():
                raise SystemExit(f"the bake wrote no radiance file at {radiance}")

        day_metadata, day_payload = encode_map(
            scratch,
            "bake/demo.exr",
            "light-map.json",
            "light-map-radiance.bin",
            PAGE_SIDE,
            DAY_SCALE,
        )
        night_metadata, night_payload = encode_map(
            scratch,
            "bake-night/demo.exr",
            "light-map-night.json",
            "light-map-night-radiance.bin",
            NIGHT_PAGE_SIDE,
            NIGHT_SCALE,
        )

        PUBLIC.mkdir(parents=True, exist_ok=True)
        shutil.copy2(day_metadata, PUBLIC / "light-map.json")
        shutil.copy2(day_payload, PUBLIC / "light-map-radiance.bin")
        shutil.copy2(night_metadata, PUBLIC / "light-map-night.json")
        shutil.copy2(night_payload, PUBLIC / "light-map-night-radiance.bin")


def copy_textures(external: list[str]) -> None:
    for uri in external:
        source = FIXTURE / uri
        if not source.is_file():
            raise SystemExit(f"the scene names a missing texture: {uri}")
        target = PUBLIC / uri
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)


def copy_assets(
    config: dict,
    site_description: dict,
    night_description: dict,
    external: list[str],
) -> None:
    PUBLIC.mkdir(parents=True, exist_ok=True)
    shutil.copy2(SCENE, PUBLIC / SCENE_NAME)
    write_json(PUBLIC / "site.bake.json", site_description)
    write_json(PUBLIC / "site-night.bake.json", night_description)
    copy_textures(external)
    if not STILL.is_file():
        raise SystemExit(
            f"the still picture is missing: {STILL.relative_to(ROOT)}; "
            "run scripts/visuals/render_home.py"
        )
    write_json(PUBLIC / "demo.json", config)


def manifest(
    description: dict,
    site_description: dict,
    night_description: dict,
    night_removed: list[str],
    night_removed_groups: list[str],
    config: dict,
    model: dict,
    external: list[str],
    software: bool,
) -> dict:
    maps: list[tuple[Path, Path]] = []
    for name in ("light-map.json", "light-map-night.json"):
        metadata_path = PUBLIC / name
        metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
        payload_path = metadata_path.with_name(metadata["radianceFile"])
        if not payload_path.is_file():
            raise SystemExit(
                f"{metadata['radianceFile']} is missing; run scripts/site_assets.py --bake"
            )
        maps.append((metadata_path, payload_path))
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
    (day_metadata, day_payload), (night_metadata, night_payload) = maps
    file_pairs = [
        (SCENE, f"demo/{SCENE_NAME}"),
        (day_metadata, "demo/light-map.json"),
        (day_payload, "demo/light-map-radiance.bin"),
        (night_metadata, "demo/light-map-night.json"),
        (night_payload, "demo/light-map-night-radiance.bin"),
        (PUBLIC / "demo.json", "demo/demo.json"),
        (PUBLIC / "site.bake.json", "demo/site.bake.json"),
        (PUBLIC / "site-night.bake.json", "demo/site-night.bake.json"),
        (STILL, "demo/still.webp"),
        (BRAND / "tandoor-mark.svg", "brand/tandoor-mark.svg"),
        (BRAND / "tandoor-favicon.svg", "brand/tandoor-favicon.svg"),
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
        "stillCommand": STILL_COMMAND,
        "buildCommand": "cargo build --release -p tandoor-cli",
        "bakeCommand": (
            f"target/release/tandoor bake <scratch>/{SCENE_NAME} "
            "<scratch>/site.bake.json --out <scratch>/bake --force"
            + (" --software" if software else "")
        ),
        "nightBakeCommand": (
            f"target/release/tandoor bake <scratch>/{SCENE_NAME} "
            "<scratch>/site-night.bake.json --out <scratch>/bake-night --force"
            + (" --software" if software else "")
        ),
        "encodeCommand": (
            f"npx --yes @null3d/cli@{CLI_VERSION} assets lightmap encode "
            f"bake/demo.exr out/light-map.json --gltf {SCENE_NAME} "
            f"--uv {UV_SET} --encoding {ENCODING} --percentile {PERCENTILE} "
            f"--target {TARGET} --scale {DAY_SCALE:g} "
            "--radiance-file light-map-radiance.bin"
        ),
        "nightEncodeCommand": (
            f"npx --yes @null3d/cli@{CLI_VERSION} assets lightmap encode "
            f"bake-night/demo.exr out/light-map-night.json --gltf {SCENE_NAME} "
            f"--uv {UV_SET} --encoding {ENCODING} --percentile {PERCENTILE} "
            f"--target {TARGET} --scale {NIGHT_SCALE:g} "
            "--radiance-file light-map-night-radiance.bin"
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
        "nightDerivedBakeDescription": {
            "path": "site/public/demo/site-night.bake.json",
            "sha256": sha256(PUBLIC / "site-night.bake.json"),
            "pageSide": NIGHT_PAGE_SIDE,
            "removedLights": night_removed,
            "removedGroups": night_removed_groups,
        },
        "pageSide": PAGE_SIDE,
        "nightPageSide": NIGHT_PAGE_SIDE,
        "nightPageNote": NIGHT_PAGE_NOTE,
        "settings": description["settings"],
        "encoding": ENCODING,
        "dayScale": DAY_SCALE,
        "nightScale": NIGHT_SCALE,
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
    parser.add_argument(
        "--software",
        action="store_true",
        help="trace on the CPU instead of the GPU",
    )
    args = parser.parse_args()

    (
        description,
        site_description,
        night_description,
        night_removed,
        night_removed_groups,
    ) = derive_description()
    model = glb_json(SCENE)
    external = external_textures(model)
    config = page_config(description, model)

    if not args.bake:
        copy_assets(config, site_description, night_description, external)
        if not MANIFEST.is_file():
            raise SystemExit("site/assets.json is missing; run --bake")
        data = json.loads(MANIFEST.read_text(encoding="utf-8"))
        print(
            f"copied {len(data['files'])} site files, {data['totalBytes']:,} bytes "
            f"of a {data['budget']['totalBytes']:,}-byte budget"
        )
        return

    write_json(PUBLIC / "demo.json", config)
    bake_and_encode(site_description, night_description, args.software)
    copy_assets(config, site_description, night_description, external)
    data = manifest(
        description,
        site_description,
        night_description,
        night_removed,
        night_removed_groups,
        config,
        model,
        external,
        args.software,
    )
    write_json(MANIFEST, data)
    print(
        f"wrote {len(data['files'])} site files, {data['totalBytes']:,} bytes "
        f"of a {TOTAL_BUDGET:,}-byte budget"
    )
    for entry in data["files"]:
        print(f"  {entry['bytes']:>10,}  {entry['url']}")


if __name__ == "__main__":
    main()

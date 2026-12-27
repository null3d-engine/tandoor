#!/usr/bin/env python3
"""Build the demo site's generated assets.

The live page needs files that the repository does not author by hand: a day
light map, a night light map, a page configuration, and a still picture for a
browser without the live scene. This script makes them, and it copies the home
scene and the maps into the site's static folder.

The site bakes the committed description's settings without a change. The day
page side is 960 and the night page side is 896, rather than the fixture's
2048, so the maps and the scene stay within the demo's delivery budget; every
other page, light and setting comes from the committed file. The day
description lights the room with a midday sun and sky; the committed night
description replaces them with a sunset sun and warm sky and dims the interior
practical lights.

Run ``--bake`` on a machine with a GPU to trace the scene and encode the map.
The committed outputs then let a machine without a GPU build the site:

    python3 scripts/site_assets.py --bake   # bakes, encodes and copies
    python3 scripts/site_assets.py          # copies the committed outputs

After each encode the script reads the baked radiance over the chart-covering
texels and records its 99.9 percentile and peak against the explicit day and
night scales. It warns when the percentile is above the scale, because that
tail clips.

The still picture comes from scripts/visuals/render_home.py, which rebuilds
the lights from the day description; this script checks that the still is
present and records it in the manifest.

The encoded map is made only through the pinned Null3D encoder. No engine code
or game asset is part of this repository.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from array import array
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
ENCODING = "rgb8"
PERCENTILE = 99.9
TARGET = 0.9
# The explicit radiance span of each map. The day scale clears the sun pool's
# 99.9 percentile, so the pool is not saturated and the interior keeps a usable
# range; the night scale clears the sunset map's top percentile and peak with
# headroom, while staying below the day scale so its precision is no coarser.
DAY_SCALE = 128.0
NIGHT_SCALE = 96.0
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
NIGHT_DESCRIPTION = FIXTURE / "home-room-night.bake.json"
SCENE = FIXTURE / "home-room.glb"
SCENE_NAME = "home-room.glb"
PUBLIC = ROOT / "site" / "public" / "demo"
STILL = PUBLIC / "still.webp"
BRAND = ROOT / "site" / "public" / "brand"
MANIFEST = ROOT / "site" / "assets.json"
STILL_COMMAND = (
    "blender --background --python scripts/visuals/render_home.py -- "
    "fixtures/home/home-room.glb fixtures/home/home-room.bake.json "
    "<scratch>/still.png && "
    "cwebp -q 88 <scratch>/still.png -o site/public/demo/still.webp"
)
EXR_MAGIC = 0x01312F76
EXR_ZIP_COMPRESSION = 3
EXR_SCANLINES_PER_BLOCK = 16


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


def derive_description() -> tuple[dict, dict, dict, dict]:
    description = json.loads(DESCRIPTION.read_text(encoding="utf-8"))
    night_source = json.loads(NIGHT_DESCRIPTION.read_text(encoding="utf-8"))
    for name, document in (("day", description), ("night", night_source)):
        pages = document.get("pages", [])
        if len(pages) != 1 or pages[0].get("name") != "demo":
            raise SystemExit(f"the {name} description must hold one demo page")
    day_groups = {group.get("name") for group in description.get("groups", [])}
    night_groups = {group.get("name") for group in night_source.get("groups", [])}
    if "daylight" not in day_groups:
        raise SystemExit("the day description holds no daylight group")
    if "sunset" not in night_groups or "daylight" in night_groups:
        raise SystemExit(
            "the night description must hold the sunset group and no daylight group"
        )
    site_description = derived_description(description, PAGE_SIDE)
    night_description = derived_description(
        night_source, NIGHT_PAGE_SIDE, NIGHT_PAGE_NOTE
    )
    return description, site_description, night_source, night_description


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
            "night": {"background": "#e07a4f", "environment": 0.10, "exposure": 0.72},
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


def read_exr_radiance(path: Path) -> tuple[int, int, dict[str, array]]:
    """Read the 32-bit float RGB ZIP scanline EXR that tandoor writes."""
    data = path.read_bytes()
    if len(data) < 8:
        raise SystemExit(f"{path} is not an OpenEXR file")
    magic, version = struct.unpack("<II", data[:8])
    if magic != EXR_MAGIC or (version & 0xFF) != 2:
        raise SystemExit(f"{path} is not a version 2 OpenEXR file")
    offset = 8
    attributes: dict[str, bytes] = {}
    try:
        while True:
            end = data.index(b"\0", offset)
            name = data[offset:end].decode("ascii")
            offset = end + 1
            if not name:
                break
            end = data.index(b"\0", offset)
            offset = end + 1
            size = struct.unpack("<I", data[offset : offset + 4])[0]
            offset += 4
            attributes[name] = data[offset : offset + size]
            offset += size
    except (ValueError, UnicodeDecodeError, struct.error) as error:
        raise SystemExit(f"{path} has an unreadable OpenEXR header: {error}")

    for required in ("channels", "compression", "dataWindow", "lineOrder"):
        if required not in attributes:
            raise SystemExit(f"{path} has no {required} attribute")
    if attributes["compression"][0] != EXR_ZIP_COMPRESSION:
        raise SystemExit(f"{path} is not a ZIP scanline EXR")
    if attributes["lineOrder"][0] != 0:
        raise SystemExit(f"{path} is not written in increasing line order")
    x_min, y_min, x_max, y_max = struct.unpack("<iiii", attributes["dataWindow"])
    width = x_max - x_min + 1
    height = y_max - y_min + 1
    if width < 1 or height < 1:
        raise SystemExit(f"{path} has an empty data window")

    channel_data = attributes["channels"]
    channels: list[tuple[str, int]] = []
    cursor = 0
    while cursor < len(channel_data) and channel_data[cursor] != 0:
        end = channel_data.index(b"\0", cursor)
        name = channel_data[cursor:end].decode("ascii")
        cursor = end + 1
        pixel_type, _linear, x_sampling, y_sampling = struct.unpack(
            "<iB3xii", channel_data[cursor : cursor + 16]
        )
        cursor += 16
        if pixel_type != 2 or x_sampling != 1 or y_sampling != 1:
            raise SystemExit(f"{path} channel {name} is not a full float plane")
        channels.append((name, pixel_type))
    names = [name for name, _ in channels]
    if sorted(names) != ["B", "G", "R"]:
        raise SystemExit(f"{path} channels are {names}, not R, G and B")

    blocks = (height + EXR_SCANLINES_PER_BLOCK - 1) // EXR_SCANLINES_PER_BLOCK
    table_end = offset + blocks * 8
    if table_end > len(data):
        raise SystemExit(f"{path} is too short for its scanline table")
    offsets = struct.unpack(f"<{blocks}Q", data[offset:table_end])
    planes = {
        name: array("f", [0.0]) * (width * height) for name in names
    }
    try:
        for chunk_offset in offsets:
            y, size = struct.unpack("<ii", data[chunk_offset : chunk_offset + 8])
            start = chunk_offset + 8
            compressed = data[start : start + size]
            if len(compressed) != size:
                raise SystemExit(f"{path} has a truncated scanline block")
            rows = min(EXR_SCANLINES_PER_BLOCK, height - (y - y_min))
            raw_size = rows * width * len(channels) * 4
            if size == raw_size:
                raw = bytearray(compressed)
            else:
                raw = bytearray(zlib.decompress(compressed))
                if len(raw) != raw_size:
                    raise SystemExit(f"{path} scanline block has the wrong size")
                previous = raw[0]
                for index in range(1, raw_size):
                    value = (raw[index] + previous - 128) & 0xFF
                    previous = value
                    raw[index] = value
                half = (raw_size + 1) // 2
                reordered = bytearray(raw_size)
                reordered[0::2] = raw[:half]
                reordered[1::2] = raw[half:]
                raw = reordered
            values = struct.unpack(f"<{raw_size // 4}f", raw)
            row_start = y - y_min
            stride = width * len(channels)
            for row in range(rows):
                base = row * stride
                target = (row_start + row) * width
                for channel_index, (name, _) in enumerate(channels):
                    plane_start = base + channel_index * width
                    planes[name][target : target + width] = array(
                        "f", values[plane_start : plane_start + width]
                    )
    except (struct.error, zlib.error, ValueError) as error:
        raise SystemExit(f"{path} has an unreadable scanline block: {error}")
    return width, height, planes


def check_map_range(
    radiance_path: Path,
    payload_path: Path,
    side: int,
    scale: float,
    label: str,
) -> dict:
    """Check a baked map's 99.9 percentile and peak against its encoded scale."""
    width, height, planes = read_exr_radiance(radiance_path)
    if (width, height) != (side, side):
        raise SystemExit(
            f"{radiance_path} is {width} x {height}, not {side} x {side}"
        )
    payload = payload_path.read_bytes()
    texels = side * side
    if len(payload) != texels * 3:
        raise SystemExit(
            f"{payload_path} is {len(payload):,} bytes, not {texels * 3:,}"
        )
    red, green, blue = planes["R"], planes["G"], planes["B"]
    values: list[float] = []
    clipped = 0
    for index in range(texels):
        offset = index * 3
        if not (payload[offset] or payload[offset + 1] or payload[offset + 2]):
            continue
        value = max(red[index], green[index], blue[index])
        if not math.isfinite(value):
            raise SystemExit(
                f"the {label} map holds a non-finite texel at "
                f"({index % side}, {index // side})"
            )
        if value > scale:
            clipped += 1
        values.append(value)
    if not values:
        raise SystemExit(f"the {label} map has no covered texel")
    values.sort()
    covered = len(values)
    percentile = values[min(covered - 1, int(covered * PERCENTILE / 100.0))]
    peak = values[-1]
    return {
        "scale": scale,
        "coveredTexels": covered,
        "percentileRadiance": round(percentile, 6),
        "peakRadiance": round(peak, 6),
        "mappedPercentile": round(percentile / scale, 6),
        "clippedTexels": clipped,
        "clippedShare": round(clipped / covered, 6),
        "aboveScale": percentile > scale,
    }


def bake_and_encode(
    site_description: dict,
    night_description: dict,
    software: bool,
    keep_radiance: Path | None = None,
) -> dict:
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
        day_range = check_map_range(
            day_radiance, day_payload, PAGE_SIDE, DAY_SCALE, "day"
        )
        night_range = check_map_range(
            night_radiance, night_payload, NIGHT_PAGE_SIDE, NIGHT_SCALE, "night"
        )
        if keep_radiance is not None:
            keep_radiance.mkdir(parents=True, exist_ok=True)
            for source, name in (
                (day_radiance, "day.exr"),
                (scratch / "bake" / "manifest.json", "day-manifest.json"),
                (night_radiance, "night.exr"),
                (scratch / "bake-night" / "manifest.json", "night-manifest.json"),
            ):
                if source.is_file():
                    shutil.copy2(source, keep_radiance / name)

        PUBLIC.mkdir(parents=True, exist_ok=True)
        shutil.copy2(day_metadata, PUBLIC / "light-map.json")
        shutil.copy2(day_payload, PUBLIC / "light-map-radiance.bin")
        shutil.copy2(night_metadata, PUBLIC / "light-map-night.json")
        shutil.copy2(night_payload, PUBLIC / "light-map-night-radiance.bin")
    return {
        "percentile": PERCENTILE,
        "target": TARGET,
        "day": day_range,
        "night": night_range,
    }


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
    config: dict,
    model: dict,
    external: list[str],
    software: bool,
    map_range: dict,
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
        "nightBakeDescription": str(NIGHT_DESCRIPTION.relative_to(ROOT)),
        "nightBakeDescriptionSha256": sha256(NIGHT_DESCRIPTION),
        "derivedBakeDescription": {
            "path": "site/public/demo/site.bake.json",
            "sha256": sha256(PUBLIC / "site.bake.json"),
            "pageSide": PAGE_SIDE,
        },
        "nightDerivedBakeDescription": {
            "path": "site/public/demo/site-night.bake.json",
            "sha256": sha256(PUBLIC / "site-night.bake.json"),
            "pageSide": NIGHT_PAGE_SIDE,
        },
        "pageSide": PAGE_SIDE,
        "nightPageSide": NIGHT_PAGE_SIDE,
        "nightPageNote": NIGHT_PAGE_NOTE,
        "settings": description["settings"],
        "encoding": ENCODING,
        "dayScale": DAY_SCALE,
        "nightScale": NIGHT_SCALE,
        "mapRangeCheck": map_range,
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
    parser.add_argument(
        "--keep-radiance",
        type=Path,
        help="copy the baked radiance EXRs and manifests to this folder",
    )
    args = parser.parse_args()

    (
        description,
        site_description,
        night_source,
        night_description,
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
    map_range = bake_and_encode(
        site_description,
        night_description,
        args.software,
        args.keep_radiance.resolve() if args.keep_radiance else None,
    )
    copy_assets(config, site_description, night_description, external)
    data = manifest(
        description,
        site_description,
        night_description,
        config,
        model,
        external,
        args.software,
        map_range,
    )
    write_json(MANIFEST, data)
    print(
        f"wrote {len(data['files'])} site files, {data['totalBytes']:,} bytes "
        f"of a {TOTAL_BUDGET:,}-byte budget"
    )
    for label in ("day", "night"):
        stats = map_range[label]
        print("map range " + label + ": " + json.dumps(stats))
        if stats["aboveScale"]:
            print(
                f"warning: the {label} map's {PERCENTILE} percentile is "
                f"{stats['percentileRadiance']:g}, above "
                f"{label.upper()}_SCALE={stats['scale']:g}; the tail clips. "
                "Check the look review and raise the scale if the clipping "
                "is visible.",
                file=sys.stderr,
            )
    for entry in data["files"]:
        print(f"  {entry['bytes']:>10,}  {entry['url']}")


if __name__ == "__main__":
    main()

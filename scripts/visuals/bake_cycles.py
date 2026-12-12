"""Bake the demo page with Blender Cycles, as the reference timing run.

Run it with Blender 5.3 or newer, headless:

    blender --background --python scripts/visuals/bake_cycles.py -- \
        fixtures/demo/demo-room.glb \
        fixtures/demo/demo-room.bake.json \
        --page-size 512 \
        --out out/visuals/cycles

The script reads the same scene and bake description that tandoor reads. It
rebuilds every light from the description, because the glTF format cannot carry
an area light and because a round trip through the exporter must not change a
light's power or cone. It bakes it with Cycles' DIFFUSE pass in two parts, which
matches the description's light groups:

* the indirect part uses every light and no direct contribution;
* the direct part uses only the ``direct-indirect`` lights with direct
  contribution and no indirect contribution.

The two parts are summed into one float image, so the result is the value that
the description asks for. The script writes the raw linear pixels beside an EXR,
because Blender's image save applies the view transform to the EXR. It writes a
JSON report with the measured seconds of each pass.

A page side below the committed 2048 side needs a matching
``chartMarginTexels`` entry, because the charts are packed for a 256 page. This
script does not audit the page; tandoor does, with the same description.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import struct
import sys
import time

import bpy
import numpy as np
from mathutils import Vector

LINEAR_MAGIC = b"TNDRBAKE"


def parse_arguments():
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", help="the glTF scene")
    parser.add_argument("description", help="the bake description")
    parser.add_argument("--out", required=True, help="the output folder")
    parser.add_argument("--page", type=int, default=0, help="the page index")
    parser.add_argument("--page-size", type=int, help="the page side in texels")
    parser.add_argument("--samples", type=int, help="override the sample count")
    parser.add_argument("--bounces", type=int, help="override the total bounces")
    parser.add_argument(
        "--diffuse-bounces", type=int, help="override the diffuse bounces"
    )
    parser.add_argument(
        "--glossy-bounces", type=int, help="override the glossy bounces"
    )
    parser.add_argument("--seed", type=int, help="override the sampling seed")
    parser.add_argument(
        "--clamp", type=float, help="override the indirect clamp, in L1 units"
    )
    parser.add_argument(
        "--report", help="the JSON report path; defaults beside the outputs"
    )
    return parser.parse_args(argv)


def sha256(path: str) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def blender_up(point):
    """Turn a glTF y-up point or vector into Blender's z-up frame."""

    x, y, z = point
    return Vector((x, -z, y))


def load_description(path: str) -> dict:
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


def clear_lights():
    for obj in list(bpy.context.scene.objects):
        if obj.type == "LIGHT":
            bpy.data.objects.remove(obj, do_unlink=True)


def rotation_towards(direction):
    return blender_up(direction).to_track_quat("-Z", "Y").to_euler()


def make_light(record: dict, gain: float):
    kind = record["kind"]
    name = record["name"]
    data_type = {
        "point": "POINT",
        "spot": "SPOT",
        "sun": "SUN",
        "area": "AREA",
    }[kind]
    light = bpy.data.lights.new(name, type=data_type)
    light.energy = float(record["watts"]) * gain
    light.color = tuple(float(value) for value in record["color"])
    light.use_shadow = bool(record.get("castShadows", True))
    if kind in {"point", "spot", "area"}:
        light.shadow_soft_size = float(record.get("radius", 0.0))
    if kind == "spot":
        light.spot_size = math.radians(float(record["spotSizeDeg"]))
        light.spot_blend = float(record.get("spotBlend", 0.5))
    if kind == "area":
        width, height = record.get("area", [1.0, 1.0])
        light.shape = "RECTANGLE"
        light.size = float(width)
        light.size_y = float(height)
    if "range" in record:
        light.use_custom_distance = True
        light.cutoff_distance = float(record["range"])
    obj = bpy.data.objects.new(name, light)
    bpy.context.scene.collection.objects.link(obj)
    if kind in {"point", "spot", "area"}:
        obj.location = blender_up(record["position"])
    if kind == "sun":
        obj.rotation_euler = rotation_towards(record["direction"])
    elif kind == "area":
        obj.rotation_euler = rotation_towards(record["direction"])
    elif kind == "spot":
        if "target" in record:
            direction = blender_up(record["target"]) - obj.location
        else:
            direction = blender_up(record["direction"])
        obj.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()
    return obj


def build_lights(description: dict) -> tuple[list, list]:
    """Replace the imported lights with the description's rig.

    Return every light, and the direct pass's lights: those whose group is
    ``direct-indirect`` and whose power is positive.
    """

    clear_lights()
    modes = {
        group["name"]: group["mode"] for group in description.get("groups", [])
    }
    gain = float(description.get("settings", {}).get("gain", 1.0))
    all_lights = []
    direct_lights = []
    for record in description["lights"]:
        obj = make_light(record, gain)
        all_lights.append(obj)
        mode = record.get("mode") or modes.get(record.get("group"), "indirect")
        if mode == "direct-indirect" and float(record["watts"]) * gain > 0.0:
            direct_lights.append(obj)
    return all_lights, direct_lights


def use_second_uv(obj):
    if len(obj.data.uv_layers) > 1:
        obj.data.uv_layers.active = obj.data.uv_layers[1]
        obj.data.uv_layers[1].active_render = True
        return obj.data.uv_layers[1].name
    obj.data.uv_layers.active = obj.data.uv_layers[0]
    obj.data.uv_layers[0].active_render = True
    return obj.data.uv_layers[0].name


def add_bake_image(materials, image):
    for material in materials:
        if material is None:
            continue
        material.use_nodes = True
        nodes = material.node_tree.nodes
        node = nodes.get("Tandoor Bake Target")
        if node is None:
            node = nodes.new("ShaderNodeTexImage")
            node.name = "Tandoor Bake Target"
            node.label = "tandoor bake target"
        node.image = image
        nodes.active = node


def pixels_of(image, width: int, height: int):
    pixels = np.empty(width * height * 4, dtype=np.float32)
    image.pixels.foreach_get(pixels)
    return pixels.reshape(height, width, 4)


def set_pixels(image, pixels):
    image.pixels.foreach_set(pixels.reshape(-1).astype(np.float32))


def bake_setting(scene, description: dict, args):
    settings = description.get("settings", {})
    page = description["pages"][args.page]
    size = args.page_size or page["width"]
    samples = args.samples or settings.get("samples", 256)
    bounces = args.bounces or settings.get("bounces", 10)
    diffuse = (
        args.diffuse_bounces
        if args.diffuse_bounces is not None
        else settings.get("diffuseBounces", 8)
    )
    glossy = (
        args.glossy_bounces
        if args.glossy_bounces is not None
        else settings.get("glossyBounces", 8)
    )
    seed = args.seed if args.seed is not None else settings.get("seed", 1)
    clamp = args.clamp if args.clamp is not None else settings.get("indirectClamp", 0.0)

    scene.render.engine = "CYCLES"
    cycles = scene.cycles
    cycles.device = "CPU"
    cycles.samples = samples
    cycles.use_adaptive_sampling = False
    cycles.use_denoising = False
    cycles.seed = seed
    cycles.max_bounces = bounces
    cycles.diffuse_bounces = diffuse
    cycles.glossy_bounces = glossy
    cycles.transmission_bounces = 0
    cycles.transparent_max_bounces = 8
    cycles.volume_bounces = 0
    cycles.sample_clamp_direct = 0.0
    cycles.sample_clamp_indirect = float(clamp) / 3.0 if clamp else 0.0
    return size, samples, bounces, diffuse, glossy, seed, float(clamp)


def set_lights_visible(lights, visible_names):
    for light in lights:
        light.hide_render = light.name not in visible_names


def bake_pass(scene, kind):
    bake = scene.render.bake
    bake.use_selected_to_active = False
    bake.margin = 0
    bake.use_clear = True
    bake.use_pass_direct = kind == "direct"
    bake.use_pass_indirect = kind == "indirect"
    bake.use_pass_color = False
    start = time.perf_counter()
    bpy.ops.object.bake(type="DIFFUSE")
    return time.perf_counter() - start


def write_linear(path: str, pixels, width: int, height: int):
    """Write RGB floats top-down, starting at the row a glTF mesh samples at v=0."""

    rgb = np.ascontiguousarray(pixels[::-1, :, :3], dtype="<f4")
    with open(path, "wb") as handle:
        handle.write(LINEAR_MAGIC)
        handle.write(struct.pack("<II", width, height))
        handle.write(rgb.tobytes())


def main():
    args = parse_arguments()
    scene_path = os.path.abspath(args.scene)
    description_path = os.path.abspath(args.description)
    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)

    description = load_description(description_path)
    page = description["pages"][args.page]

    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=scene_path)
    scene = bpy.context.scene

    world = bpy.data.worlds.new("World")
    world.use_nodes = True
    world.node_tree.nodes["Background"].inputs["Color"].default_value = (0, 0, 0, 1)
    world.node_tree.nodes["Background"].inputs["Strength"].default_value = 0.0
    scene.world = world

    all_lights, direct_lights = build_lights(description)

    targets = set(page["targets"])
    objects = [
        obj
        for obj in scene.objects
        if obj.type == "MESH" and obj.name in targets
    ]
    if not objects:
        raise SystemExit("the description names no target that the scene has")
    uv_names = {use_second_uv(obj) for obj in objects}

    materials = {}
    for obj in objects:
        for slot in obj.material_slots:
            if slot.material is not None:
                materials[slot.material.name] = slot.material

    size, samples, bounces, diffuse, glossy, seed, clamp = bake_setting(
        scene, description, args
    )
    scene.render.resolution_x = size
    scene.render.resolution_y = size
    scene.render.resolution_percentage = 100
    scene.render.film_transparent = False

    indirect_image = bpy.data.images.new(
        "TandoorBakeIndirect", width=size, height=size, alpha=False, float_buffer=True
    )
    indirect_image.colorspace_settings.name = "Linear Rec.709"
    direct_image = bpy.data.images.new(
        "TandoorBakeDirect", width=size, height=size, alpha=False, float_buffer=True
    )
    direct_image.colorspace_settings.name = "Linear Rec.709"

    bpy.ops.object.select_all(action="DESELECT")
    for obj in objects:
        obj.select_set(True)
    bpy.context.view_layer.objects.active = objects[0]

    set_lights_visible(all_lights, {light.name for light in all_lights})
    add_bake_image(materials.values(), indirect_image)
    indirect_seconds = bake_pass(scene, "indirect")

    set_lights_visible(all_lights, {light.name for light in direct_lights})
    add_bake_image(materials.values(), direct_image)
    direct_seconds = bake_pass(scene, "direct")

    indirect_pixels = pixels_of(indirect_image, size, size)
    direct_pixels = pixels_of(direct_image, size, size)
    combined_pixels = indirect_pixels + direct_pixels
    combined_pixels[:, :, 3] = 1.0
    image = bpy.data.images.new(
        "TandoorBake", width=size, height=size, alpha=False, float_buffer=True
    )
    image.colorspace_settings.name = "Linear Rec.709"
    set_pixels(image, combined_pixels)

    linear_path = os.path.join(out, "bake-linear.bin")
    write_linear(linear_path, combined_pixels, size, size)

    scene.render.image_settings.file_format = "OPEN_EXR"
    scene.render.image_settings.color_mode = "RGB"
    scene.render.image_settings.color_depth = "32"
    scene.render.image_settings.exr_codec = "ZIP"
    exr_path = os.path.join(out, "bake.exr")
    image.filepath_raw = exr_path
    image.file_format = "OPEN_EXR"
    image.save()

    report = {
        "tool": "Blender Cycles",
        "blender": bpy.app.version_string,
        "cpuCount": os.cpu_count(),
        "threadsMode": scene.render.threads_mode,
        "threads": scene.render.threads,
        "scene": scene_path,
        "sceneSha256": sha256(scene_path),
        "description": description_path,
        "descriptionSha256": sha256(description_path),
        "page": page["name"],
        "pageSize": size,
        "samples": samples,
        "bounces": bounces,
        "diffuseBounces": diffuse,
        "glossyBounces": glossy,
        "seed": seed,
        "indirectClamp": clamp,
        "indirectClampCycles": scene.cycles.sample_clamp_indirect,
        "uvSets": sorted(uv_names),
        "targets": len(objects),
        "materials": len(materials),
        "lights": len(all_lights),
        "directLights": sorted(light.name for light in direct_lights),
        "passes": {
            "indirectSeconds": indirect_seconds,
            "directSeconds": direct_seconds,
            "bakeSeconds": indirect_seconds + direct_seconds,
            "indirectMean": float(indirect_pixels[:, :, 0].mean()),
            "directMean": float(direct_pixels[:, :, 0].mean()),
            "combinedMean": float(combined_pixels[:, :, 0].mean()),
        },
        "outputs": {
            "linear": linear_path,
            "exr": exr_path,
        },
    }
    report_path = args.report or os.path.join(out, "cycles.json")
    with open(report_path, "w", encoding="utf-8") as handle:
        json.dump(report, handle, indent="\t")
        handle.write("\n")
    print("CYCLES_REPORT " + json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main()

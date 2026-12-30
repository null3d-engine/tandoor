"""Renders the homepage demo room for the site's still and look references.

Run it with Blender 5.3:

    blender --background --python scripts/visuals/render_home.py -- \
        fixtures/home/home-room.glb fixtures/home/home-room.bake.json \
        site/public/demo/still.png

The camera matches the live page's first view. The lights are rebuilt from the
bake description, because the glTF format cannot carry an area light and a
round trip through the exporter must not change a light's power or cone. The
world colour follows the page's look: the day sky by default, and the sunset
sky when the description holds a sunset group. Override them with ``--world``
(a ``#rrggbb`` colour) and ``--exposure`` (AgX view stops). The scene comes
from the repository's own generator. No game asset is used.

Convert the rendered picture to the site's still with:

    cwebp -q 88 site/public/demo/still.png -o site/public/demo/still.webp
"""

import argparse
import json
import math
import os
import sys

import bpy
from mathutils import Vector

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bake_cycles import build_lights  # noqa: E402

# The live page's camera in the scene's axes: an upright camera at the south
# east corner, looking at the room's far wall. The vertical field is the page's.
CAMERA_POSITION = (2.3, -1.5, 1.75)
CAMERA_TARGET = (0.0, 0.55, 0.9)
CAMERA_FOV = 62.0
# The page's look backgrounds in sRGB, and the AgX reference exposures.
DAY_WORLD = "#8ec5f0"
NIGHT_WORLD = "#e07a4f"
DAY_EXPOSURE = -1.5
NIGHT_EXPOSURE = -2.0
SAMPLES = 64


def srgb_to_linear(value):
    if value <= 0.04045:
        return value / 12.92
    return ((value + 0.055) / 1.055) ** 2.4


def hex_colour(value):
    text = value.lstrip("#")
    if len(text) != 6:
        raise SystemExit(f"the world colour must be #rrggbb, not {value!r}")
    try:
        channels = [int(text[index : index + 2], 16) / 255.0 for index in (0, 2, 4)]
    except ValueError:
        raise SystemExit(f"the world colour must be #rrggbb, not {value!r}")
    return tuple(srgb_to_linear(channel) for channel in channels)


def description_mode(description):
    groups = {group.get("name") for group in description.get("groups", [])}
    if "daylight" in groups:
        return "day"
    if "sunset" in groups:
        return "night"
    raise SystemExit("the description must hold a daylight or sunset light group")


def parse_arguments():
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model", help="the glTF scene")
    parser.add_argument("description", help="the bake description")
    parser.add_argument("output", help="the output PNG")
    parser.add_argument(
        "--world",
        help="the sky world colour as #rrggbb (default: the page's look for the mode)",
    )
    parser.add_argument(
        "--exposure",
        type=float,
        help="the AgX view exposure in stops (default: the mode's reference)",
    )
    return parser.parse_args(argv)


def main():
    args = parse_arguments()
    model = os.path.abspath(args.model)
    description_path = os.path.abspath(args.description)
    output = os.path.abspath(args.output)
    os.makedirs(os.path.dirname(output) or ".", exist_ok=True)
    with open(description_path, encoding="utf-8") as handle:
        description = json.load(handle)

    mode = description_mode(description)
    world_hex = args.world or (DAY_WORLD if mode == "day" else NIGHT_WORLD)
    world_colour = hex_colour(world_hex)
    exposure = (
        args.exposure
        if args.exposure is not None
        else (DAY_EXPOSURE if mode == "day" else NIGHT_EXPOSURE)
    )

    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=model)

    lights, _ = build_lights(description)
    if len(lights) != len(description.get("lights", [])):
        raise SystemExit("the light rig does not match the bake description")

    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    scene.cycles.device = "CPU"
    scene.cycles.samples = SAMPLES
    scene.cycles.use_denoising = True
    scene.render.resolution_x = 1280
    scene.render.resolution_y = 720
    scene.render.resolution_percentage = 100
    scene.render.film_transparent = False
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.exposure = exposure
    scene.view_settings.look = "AgX - Medium High Contrast"

    world = bpy.data.worlds.new("World")
    scene.world = world
    world.use_nodes = True
    background = world.node_tree.nodes["Background"]
    background.inputs["Color"].default_value = (*world_colour, 1.0)
    background.inputs["Strength"].default_value = 1.0

    camera_data = bpy.data.cameras.new("Camera")
    camera_data.sensor_fit = "VERTICAL"
    camera_data.angle = math.radians(CAMERA_FOV)
    camera = bpy.data.objects.new("Camera", camera_data)
    scene.collection.objects.link(camera)
    camera.location = CAMERA_POSITION
    target = Vector(CAMERA_TARGET)
    camera.rotation_euler = (target - camera.location).to_track_quat("-Z", "Y").to_euler()
    scene.camera = camera

    scene.render.image_settings.file_format = "PNG"
    scene.render.filepath = output
    bpy.ops.render.render(write_still=True)
    print(f"MODE {mode}")
    print(f"LIGHTS {len(lights)}")
    print(f"RENDERED {output}")


if __name__ == "__main__":
    main()

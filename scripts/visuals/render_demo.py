"""Renders the demo scene for the README and the docs.

Run it with Blender 5.3:

    blender --background --python scripts/visuals/render_demo.py -- \
        fixtures/demo/demo-room.glb fixtures/demo/demo-room.bake.json \
        docs/images/index/hero.png

The scene comes from the repository's own generator. The lights are rebuilt
from the committed bake description, because the glTF format cannot carry an
area light and a round trip through the exporter must not change a light's
power or cone. The world is a blue sky fill beyond the window; the bake
description carries no world light. No game asset is used.
"""

import argparse
import json
import os
import sys

import bpy
from mathutils import Vector

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bake_cycles import build_lights  # noqa: E402

SAMPLES = 48
EXPOSURE = -2.4
WORLD_COLOR = (0.12, 0.18, 0.30)
WORLD_STRENGTH = 1.4
CAMERA_POSITION = (2.65, -1.85, 2.0)
CAMERA_TARGET = (0.1, 0.30, 0.85)
CAMERA_LENS = 22.0


def parse_arguments():
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model", help="the glTF scene")
    parser.add_argument("description", help="the bake description")
    parser.add_argument("output", help="the output PNG")
    parser.add_argument(
        "--exposure", type=float, default=EXPOSURE, help="the AgX view exposure"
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
    scene.view_settings.exposure = args.exposure
    scene.view_settings.look = "AgX - Medium High Contrast"

    world = bpy.data.worlds.new("World")
    scene.world = world
    world.use_nodes = True
    background = world.node_tree.nodes["Background"]
    background.inputs["Color"].default_value = (*WORLD_COLOR, 1.0)
    background.inputs["Strength"].default_value = WORLD_STRENGTH

    camera_data = bpy.data.cameras.new("Camera")
    camera = bpy.data.objects.new("Camera", camera_data)
    scene.collection.objects.link(camera)
    camera.location = CAMERA_POSITION
    target = Vector(CAMERA_TARGET)
    camera.rotation_euler = (target - camera.location).to_track_quat("-Z", "Y").to_euler()
    camera_data.lens = CAMERA_LENS
    scene.camera = camera

    scene.render.image_settings.file_format = "PNG"
    scene.render.filepath = output
    bpy.ops.render.render(write_still=True)
    print(f"LIGHTS {len(lights)}")
    print(f"RENDERED {output}")


if __name__ == "__main__":
    main()

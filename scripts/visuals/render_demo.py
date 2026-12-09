"""Renders the demo scene for the README and the docs.

Run it with Blender 5.3:

    blender --background --python scripts/visuals/render_demo.py -- \
        fixtures/demo/demo-room.glb docs/images/index/hero.png

The scene comes from the repository's own generator. No game asset is used.
"""

import os
import sys

import bpy
from mathutils import Vector


def arguments():
    args = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    if len(args) != 2:
        raise SystemExit("usage: render_demo.py -- <model.glb> <output.png>")
    return os.path.abspath(args[0]), os.path.abspath(args[1])


def main():
    model, output = arguments()
    os.makedirs(os.path.dirname(output), exist_ok=True)

    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=model)

    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    scene.cycles.device = "CPU"
    scene.cycles.samples = 48
    scene.cycles.use_denoising = True
    scene.render.resolution_x = 1280
    scene.render.resolution_y = 720
    scene.render.resolution_percentage = 100
    scene.render.film_transparent = False
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.exposure = -2.4
    scene.view_settings.look = "AgX - Medium High Contrast"

    world = bpy.data.worlds.new("World")
    scene.world = world
    world.use_nodes = True
    background = world.node_tree.nodes["Background"]
    background.inputs["Color"].default_value = (0.12, 0.18, 0.30, 1.0)
    background.inputs["Strength"].default_value = 1.4

    camera_data = bpy.data.cameras.new("Camera")
    camera = bpy.data.objects.new("Camera", camera_data)
    scene.collection.objects.link(camera)
    camera.location = (2.65, -1.85, 2.0)
    target = Vector((0.1, 0.30, 0.85))
    camera.rotation_euler = (target - camera.location).to_track_quat("-Z", "Y").to_euler()
    camera_data.lens = 22.0
    scene.camera = camera

    scene.render.image_settings.file_format = "PNG"
    scene.render.filepath = output
    bpy.ops.render.render(write_still=True)
    print(f"RENDERED {output}")


if __name__ == "__main__":
    main()

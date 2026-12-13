"""Renders the homepage demo room for the site's still picture.

Run it with Blender 5.3:

    blender --background --python scripts/visuals/render_home.py -- \
        fixtures/home/home-room.glb site/public/demo/still.png

The camera matches the live page's first view, and the day lighting matches the
bake: the scene's own sun, a sky panel beyond the glazed wall, and a sky world.
The scene comes from the repository's own generator. No game asset is used.

Convert the rendered picture to the site's still with:

    cwebp -q 88 site/public/demo/still.png -o site/public/demo/still.webp
"""

import math
import os
import sys

import bpy
from mathutils import Vector

# The live page's camera in the scene's axes: an upright camera at the south
# east corner, looking at the room's far wall. The vertical field is the page's.
CAMERA_POSITION = (2.3, -1.5, 1.75)
CAMERA_TARGET = (0.0, 0.55, 0.9)
CAMERA_FOV = 62.0
# The glazed opening's sky panel, which a glTF file cannot carry as an area
# light. Its place, size, colour and power match the bake description.
SKY_POSITION = (0.0, 2.3, 1.4)
SKY_SIZE = (3.6, 2.1)
SKY_POWER = 2000.0
SKY_COLOR = (0.45, 0.62, 0.95)
# The page's day sky in linear light.
WORLD_COLOR = (0.27, 0.56, 0.87)
EXPOSURE = -1.5
SAMPLES = 64


def arguments():
    args = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    if len(args) != 2:
        raise SystemExit("usage: render_home.py -- <model.glb> <output.png>")
    return os.path.abspath(args[0]), os.path.abspath(args[1])


def main():
    model, output = arguments()
    os.makedirs(os.path.dirname(output), exist_ok=True)

    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=model)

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
    scene.view_settings.exposure = EXPOSURE
    scene.view_settings.look = "AgX - Medium High Contrast"

    world = bpy.data.worlds.new("World")
    scene.world = world
    world.use_nodes = True
    background = world.node_tree.nodes["Background"]
    background.inputs["Color"].default_value = (*WORLD_COLOR, 1.0)
    background.inputs["Strength"].default_value = 1.0

    sky_data = bpy.data.lights.new("window_sky", type="AREA")
    sky_data.shape = "RECTANGLE"
    sky_data.size, sky_data.size_y = SKY_SIZE
    sky_data.energy = SKY_POWER
    sky_data.color = SKY_COLOR
    sky = bpy.data.objects.new("window_sky", sky_data)
    scene.collection.objects.link(sky)
    sky.location = SKY_POSITION
    sky.rotation_euler = (-math.pi / 2.0, 0.0, 0.0)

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
    print(f"RENDERED {output}")


if __name__ == "__main__":
    main()

"""Render the demo scene lit by a tandoor light map, for the concept video.

Run it with Blender 5.3 or newer, headless:

    blender --background --python scripts/visuals/render_reveal.py -- \
        fixtures/demo/demo-room.glb \
        fixtures/demo/demo-room.bake.json \
        out/visuals/tandoor-runs/run-1/demo.exr \
        out/visuals/frames/lit.png \
        --width 1200 --height 676

The camera matches the README hero picture. Every target material takes the
baked light map through the second UV set and multiplies it by its own base
colour; the surface emits that product, so the render needs no lights. Blockers
keep their materials and receive only a very dim world fill, which reads as a
silhouette. The result is the scene as the light map holds it, not a new render
with the scene's lamps.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

import bpy
from mathutils import Vector


def parse_arguments():
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", help="the glTF scene")
    parser.add_argument("description", help="the bake description")
    parser.add_argument("lightmap", help="the tandoor radiance EXR")
    parser.add_argument("output", help="the output PNG")
    parser.add_argument("--width", type=int, default=1200)
    parser.add_argument("--height", type=int, default=675)
    parser.add_argument("--exposure", type=float, default=-2.4)
    parser.add_argument(
        "--look", default="AgX - Medium High Contrast", help="the AgX look"
    )
    return parser.parse_args(argv)


def find_principled(material):
    if not material or not material.use_nodes:
        return None
    for node in material.node_tree.nodes:
        if node.type == "BSDF_PRINCIPLED":
            return node
    return None


def add_preview(material, lightmap, uv_name):
    """Route a material's base colour times the light map into an emission."""

    principled = find_principled(material)
    if principled is None:
        return
    nodes = material.node_tree.nodes
    links = material.node_tree.links
    output = next(
        (node for node in nodes if node.type == "OUTPUT_MATERIAL"), None
    )
    if output is None:
        output = nodes.new("ShaderNodeOutputMaterial")

    base = principled.inputs["Base Color"]
    multiply = nodes.get("Tandoor Light Map Multiply")
    if multiply is None:
        multiply = nodes.new("ShaderNodeMixRGB")
        multiply.name = "Tandoor Light Map Multiply"
        multiply.blend_type = "MULTIPLY"
        multiply.inputs[0].default_value = 1.0
        texture = nodes.new("ShaderNodeTexImage")
        texture.name = "Tandoor Light Map"
        texture.image = lightmap
        coordinates = nodes.new("ShaderNodeUVMap")
        coordinates.uv_map = uv_name
        links.new(coordinates.outputs["UV"], texture.inputs["Vector"])
        links.new(texture.outputs["Color"], multiply.inputs[2])
        emission = nodes.new("ShaderNodeEmission")
        emission.name = "Tandoor Light Map Emission"
        emission.inputs["Strength"].default_value = 1.0
        links.new(multiply.outputs["Color"], emission.inputs["Color"])
        links.new(emission.outputs["Emission"], output.inputs["Surface"])
    if base.is_linked:
        links.new(base.links[0].from_socket, multiply.inputs[1])
    else:
        multiply.inputs[1].default_value = base.default_value
    material.blend_method = "OPAQUE"


def main():
    args = parse_arguments()
    scene_path = os.path.abspath(args.scene)
    lightmap_path = os.path.abspath(args.lightmap)
    output = os.path.abspath(args.output)
    os.makedirs(os.path.dirname(output), exist_ok=True)

    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=scene_path)
    scene = bpy.context.scene
    description = json.loads(Path(args.description).read_text(encoding="utf-8"))
    targets = set(description["pages"][0]["targets"])
    blockers = set(description["pages"][0]["blockers"])

    lightmap = bpy.data.images.load(lightmap_path)
    lightmap.colorspace_settings.name = "Non-Color"

    uv_name = None
    for obj in scene.objects:
        if obj.type != "MESH" or len(obj.data.uv_layers) < 2:
            continue
        if uv_name is None:
            uv_name = obj.data.uv_layers[1].name
    if uv_name is None:
        raise SystemExit("the scene has no second UV set")

    for obj in scene.objects:
        if obj.type != "MESH" or obj.name not in targets:
            continue
        for slot in obj.material_slots:
            add_preview(slot.material, lightmap, uv_name)

    for obj in scene.objects:
        if obj.type != "MESH" or obj.name not in blockers:
            continue
        if obj.name == "emissive_panel":
            continue
        colour = (0.012, 0.011, 0.010, 1.0)
        if obj.name == "glass_pane":
            colour = (0.008, 0.014, 0.030, 1.0)
        material = bpy.data.materials.new(f"preview_blocker_{obj.name}")
        material.use_nodes = True
        nodes = material.node_tree.nodes
        nodes.clear()
        material_output = nodes.new("ShaderNodeOutputMaterial")
        emission = nodes.new("ShaderNodeEmission")
        emission.inputs["Color"].default_value = colour
        emission.inputs["Strength"].default_value = 1.0
        material.node_tree.links.new(
            emission.outputs["Emission"], material_output.inputs["Surface"]
        )
        for slot in obj.material_slots:
            slot.material = material

    for obj in list(scene.objects):
        if obj.type == "LIGHT":
            bpy.data.objects.remove(obj, do_unlink=True)

    world = bpy.data.worlds.new("World")
    world.use_nodes = True
    background = world.node_tree.nodes["Background"]
    background.inputs["Color"].default_value = (0.010, 0.012, 0.016, 1.0)
    background.inputs["Strength"].default_value = 1.0
    scene.world = world

    camera_data = bpy.data.cameras.new("Camera")
    camera = bpy.data.objects.new("Camera", camera_data)
    scene.collection.objects.link(camera)
    camera.location = (2.65, -1.85, 2.0)
    target = Vector((0.1, 0.30, 0.85))
    camera.rotation_euler = (target - camera.location).to_track_quat(
        "-Z", "Y"
    ).to_euler()
    camera_data.lens = 22.0
    scene.camera = camera

    scene.render.engine = "CYCLES"
    scene.cycles.device = "CPU"
    scene.cycles.samples = 1
    scene.cycles.use_adaptive_sampling = False
    scene.cycles.use_denoising = False
    scene.cycles.max_bounces = 0
    scene.cycles.transmission_bounces = 0
    scene.render.resolution_x = args.width
    scene.render.resolution_y = args.height
    scene.render.resolution_percentage = 100
    scene.render.film_transparent = False
    scene.view_settings.view_transform = "AgX"
    scene.view_settings.exposure = args.exposure
    scene.view_settings.look = args.look
    scene.render.image_settings.file_format = "PNG"
    scene.render.image_settings.color_mode = "RGB"
    scene.render.image_settings.color_depth = "8"
    scene.render.filepath = output
    bpy.ops.render.render(write_still=True)
    print(f"RENDERED {output}")


if __name__ == "__main__":
    main()

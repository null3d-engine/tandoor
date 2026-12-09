"""Builds the demo scene that lives in this repository.

Run it with Blender 5.3 or newer, headless:

    blender --background --python scripts/scenes/demo_room.py -- fixtures/demo

It writes `demo-room.glb`, `demo-room.bake.json`, a 4096-page variant of the
same description, the textures the materials use, and a short README.

The scene is a material and lighting testbed:

- matte plaster and cloth, textured oak with a normal map;
- ceramic, marble and a clearcoated box;
- brass, steel with a metallic-roughness map, iron and copper;
- a glass pane with transmission, an emissive panel and an alpha-masked label;
- point, spot, sun and area lights, with warm, cool and accent colours;
- a range-limited point, a shadowless bake-only spill and a shadowless decal.

Nothing here comes from a game project. The geometry, the materials, the
textures, the lights and the description are made by this script.
"""

import json
import math
import os
import sys

import bpy
from mathutils import Vector

ROOM_CUTS = 96
FURNITURE_CUTS = 8
PAGE_SIZE = 2048
DIRECTION_SIZE = 1024
TEXTURE_SIZE = 256
TEXTURE_DIR = "textures"


def parse_args():
    args = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    return os.path.abspath(args[0]) if args else os.path.abspath("fixtures/demo")


def clear_scene():
    bpy.ops.wm.read_factory_settings(use_empty=True)


def apply_scale(obj):
    bpy.context.view_layer.objects.active = obj
    obj.select_set(True)
    bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
    obj.select_set(False)


def subdivide(obj, cuts):
    if cuts <= 0:
        return
    bpy.context.view_layer.objects.active = obj
    obj.select_set(True)
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="SELECT")
    bpy.ops.mesh.subdivide(number_cuts=cuts)
    bpy.ops.object.mode_set(mode="OBJECT")
    obj.select_set(False)


def ensure_uv_maps(obj):
    mesh = obj.data
    if not mesh.uv_layers:
        mesh.uv_layers.new(name="UVMap")
    if "UVMap" not in mesh.uv_layers:
        mesh.uv_layers.new(name="UVMap")
    if "LightMap" in mesh.uv_layers:
        mesh.uv_layers.remove(mesh.uv_layers["LightMap"])
    light = mesh.uv_layers.new(name="LightMap")
    mesh.uv_layers.active = light
    light.active_render = True
    return light


def copy_uv(source, target):
    for index, loop in enumerate(target.data):
        loop.uv = source.data[index].uv


def planar_light_map(obj):
    light = ensure_uv_maps(obj)
    copy_uv(obj.data.uv_layers["UVMap"], light)


def smart_light_map(obj):
    ensure_uv_maps(obj)
    bpy.context.view_layer.objects.active = obj
    obj.select_set(True)
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="SELECT")
    bpy.ops.uv.smart_project(
        angle_limit=math.radians(66.0),
        island_margin=0.02,
        area_weight=0.0,
        correct_aspect=True,
        scale_to_bounds=True,
    )
    bpy.ops.object.mode_set(mode="OBJECT")
    obj.select_set(False)


def finish_mesh(obj, mat, smart=False):
    obj.data.materials.append(mat)
    if smart:
        smart_light_map(obj)
    else:
        planar_light_map(obj)
    return obj


def plane(name, size, location, rotation, cuts, mat):
    bpy.ops.mesh.primitive_plane_add(size=1.0, location=location, rotation=rotation)
    obj = bpy.context.active_object
    obj.name = name
    obj.scale = (size[0], size[1], 1.0)
    apply_scale(obj)
    subdivide(obj, cuts)
    return finish_mesh(obj, mat)


def box(name, size, location, cuts, mat):
    bpy.ops.mesh.primitive_cube_add(size=1.0, location=location)
    obj = bpy.context.active_object
    obj.name = name
    obj.scale = size
    apply_scale(obj)
    subdivide(obj, cuts)
    return finish_mesh(obj, mat, smart=True)


def cylinder(name, radius, depth, location, mat, vertices=48, cuts=2):
    bpy.ops.mesh.primitive_cylinder_add(
        vertices=vertices, radius=radius, depth=depth, location=location
    )
    obj = bpy.context.active_object
    obj.name = name
    subdivide(obj, cuts)
    return finish_mesh(obj, mat, smart=True)


def save_texture(name, pixels, directory, non_color=False):
    size = TEXTURE_SIZE
    image = bpy.data.images.new(name, width=size, height=size, alpha=True)
    if non_color:
        image.colorspace_settings.name = "Non-Color"
    image.pixels.foreach_set(pixels)
    path = os.path.join(directory, f"{name}.png")
    image.filepath_raw = path
    image.file_format = "PNG"
    image.save()
    return image


def make_textures(directory):
    size = TEXTURE_SIZE
    os.makedirs(directory, exist_ok=True)
    textures = {}

    def wood(x, y):
        grain = 0.5 + 0.5 * math.sin(
            x * 0.14 + 3.0 * math.sin(y * 0.03) + 2.0 * math.sin((x + y) * 0.02)
        )
        return (0.28 + 0.14 * grain, 0.16 + 0.09 * grain, 0.08 + 0.05 * grain, 1.0)

    textures["wood"] = save_texture(
        "wood",
        [component for y in range(size) for x in range(size) for component in wood(x, y)],
        directory,
    )

    def cloth(x, y):
        weave = 0.5 + 0.5 * math.sin(x * 1.7) * math.sin(y * 1.7)
        fleck = 0.03 * math.sin(x * 0.4 + y * 0.7)
        return (
            0.09 + 0.06 * weave + fleck,
            0.20 + 0.10 * weave + fleck,
            0.14 + 0.07 * weave + fleck,
            1.0,
        )

    textures["cloth"] = save_texture(
        "cloth",
        [component for y in range(size) for x in range(size) for component in cloth(x, y)],
        directory,
    )

    def marble(x, y):
        vein = abs(math.sin(x * 0.03 + 4.0 * math.sin(y * 0.05) + 0.4 * math.sin((x - y) * 0.09)))
        tone = 0.72 + 0.16 * vein
        return (tone, tone * 0.97, tone * 0.92, 1.0)

    textures["marble"] = save_texture(
        "marble",
        [component for y in range(size) for x in range(size) for component in marble(x, y)],
        directory,
    )

    def brushed(x, y):
        line = 0.5 + 0.5 * math.sin(y * 1.9 + 0.6 * math.sin(x * 0.05))
        return (1.0, 0.18 + 0.45 * line, 1.0, 1.0)

    textures["metal_orm"] = save_texture(
        "metal_orm",
        [component for y in range(size) for x in range(size) for component in brushed(x, y)],
        directory,
        non_color=True,
    )

    def wood_normal(x, y):
        slope_x = 0.10 * math.sin(x * 0.14 + 3.0 * math.sin(y * 0.03))
        slope_y = 0.06 * math.sin(y * 0.2 + x * 0.04)
        length = math.sqrt(slope_x * slope_x + slope_y * slope_y + 1.0)
        return (
            0.5 - 0.5 * slope_x / length,
            0.5 - 0.5 * slope_y / length,
            0.5 + 0.5 / length,
            1.0,
        )

    textures["wood_normal"] = save_texture(
        "wood_normal",
        [component for y in range(size) for x in range(size) for component in wood_normal(x, y)],
        directory,
        non_color=True,
    )

    def cloth_normal(x, y):
        slope_x = 0.25 * math.cos(x * 1.7) * math.sin(y * 1.7)
        slope_y = 0.25 * math.sin(x * 1.7) * math.cos(y * 1.7)
        length = math.sqrt(slope_x * slope_x + slope_y * slope_y + 1.0)
        return (
            0.5 - 0.5 * slope_x / length,
            0.5 - 0.5 * slope_y / length,
            0.5 + 0.5 / length,
            1.0,
        )

    textures["cloth_normal"] = save_texture(
        "cloth_normal",
        [component for y in range(size) for x in range(size) for component in cloth_normal(x, y)],
        directory,
        non_color=True,
    )

    def label(x, y):
        dx = (x - size / 2.0) / (size * 0.34)
        dy = (y - size / 2.0) / (size * 0.34)
        radius = math.sqrt(dx * dx + dy * dy)
        if radius <= 1.0:
            tone = 0.88 if radius < 0.82 else 0.55
            return (tone, tone * 0.78, tone * 0.38, 1.0)
        return (0.0, 0.0, 0.0, 0.0)

    textures["label"] = save_texture(
        "label",
        [component for y in range(size) for x in range(size) for component in label(x, y)],
        directory,
    )

    return textures


def material(name, colour, roughness=0.8, metallic=0.0):
    value = bpy.data.materials.new(name)
    value.use_nodes = True
    shader = value.node_tree.nodes.get("Principled BSDF")
    shader.inputs["Base Color"].default_value = (*colour, 1.0)
    shader.inputs["Roughness"].default_value = roughness
    shader.inputs["Metallic"].default_value = metallic
    return value


def textured_material(
    name,
    image,
    *,
    normal=None,
    orm=None,
    roughness=0.5,
    metallic=0.0,
    base_color=None,
    clearcoat=0.0,
    transmission=0.0,
    emission=None,
    alpha=False,
):
    value = bpy.data.materials.new(name)
    value.use_nodes = True
    nodes = value.node_tree.nodes
    links = value.node_tree.links
    shader = nodes.get("Principled BSDF")
    shader.inputs["Roughness"].default_value = roughness
    shader.inputs["Metallic"].default_value = metallic
    if base_color is not None:
        shader.inputs["Base Color"].default_value = (*base_color, 1.0)
    if clearcoat > 0.0:
        shader.inputs["Coat Weight"].default_value = clearcoat
    if transmission > 0.0:
        shader.inputs["Transmission Weight"].default_value = transmission
        shader.inputs["IOR"].default_value = 1.5
    if emission is not None:
        shader.inputs["Emission Color"].default_value = (*emission, 1.0)
        shader.inputs["Emission Strength"].default_value = 4.0

    uv = nodes.new("ShaderNodeUVMap")
    uv.uv_map = "UVMap"

    if image is not None:
        texture = nodes.new("ShaderNodeTexImage")
        texture.image = image
        links.new(uv.outputs["UV"], texture.inputs["Vector"])
        links.new(texture.outputs["Color"], shader.inputs["Base Color"])
        if alpha:
            links.new(texture.outputs["Alpha"], shader.inputs["Alpha"])
            if hasattr(value, "blend_method"):
                value.blend_method = "CLIP"
            if hasattr(value, "alpha_threshold"):
                value.alpha_threshold = 0.5

    if normal is not None:
        normal_texture = nodes.new("ShaderNodeTexImage")
        normal_texture.image = normal
        normal_texture.image.colorspace_settings.name = "Non-Color"
        normal_map = nodes.new("ShaderNodeNormalMap")
        links.new(uv.outputs["UV"], normal_texture.inputs["Vector"])
        links.new(normal_texture.outputs["Color"], normal_map.inputs["Color"])
        links.new(normal_map.outputs["Normal"], shader.inputs["Normal"])

    if orm is not None:
        orm_texture = nodes.new("ShaderNodeTexImage")
        orm_texture.image = orm
        orm_texture.image.colorspace_settings.name = "Non-Color"
        separate = nodes.new("ShaderNodeSeparateColor")
        links.new(uv.outputs["UV"], orm_texture.inputs["Vector"])
        links.new(orm_texture.outputs["Color"], separate.inputs["Color"])
        links.new(separate.outputs["Green"], shader.inputs["Roughness"])
        links.new(separate.outputs["Blue"], shader.inputs["Metallic"])

    return value


def build_materials(directory):
    textures = make_textures(directory)
    return {
        "plaster": material("plaster", (0.45, 0.38, 0.30), 0.88),
        "ceiling": material("ceiling", (0.55, 0.52, 0.46), 0.9),
        "oak": textured_material(
            "oak", textures["wood"], normal=textures["wood_normal"], roughness=0.62
        ),
        "cloth": textured_material(
            "cloth", textures["cloth"], normal=textures["cloth_normal"], roughness=0.95
        ),
        "ceramic": material("ceramic", (0.86, 0.82, 0.72), 0.16),
        "brass": material("brass", (0.92, 0.72, 0.32), 0.24, metallic=1.0),
        "steel": textured_material(
            "steel",
            None,
            orm=textures["metal_orm"],
            base_color=(0.62, 0.62, 0.64),
            roughness=0.35,
            metallic=1.0,
        ),
        "iron": material("iron", (0.13, 0.13, 0.14), 0.72, metallic=1.0),
        "copper": material("copper", (0.95, 0.52, 0.30), 0.30, metallic=1.0),
        "marble": textured_material("marble", textures["marble"], roughness=0.22),
        "glass": textured_material("glass", None, roughness=0.05, transmission=1.0),
        "varnish": textured_material(
            "varnish",
            textures["wood"],
            normal=textures["wood_normal"],
            roughness=0.12,
            clearcoat=1.0,
        ),
        "emissive": textured_material(
            "emissive", None, roughness=0.5, emission=(1.0, 0.68, 0.35)
        ),
        "label": textured_material("label", textures["label"], roughness=0.55, alpha=True),
        "column": material("column", (0.40, 0.37, 0.32), 0.85),
    }


def build_room(mats):
    targets = []
    blockers = []

    targets.append(plane("floor", (6.0, 4.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0), ROOM_CUTS, mats["oak"]))
    targets.append(
        plane("ceiling", (6.0, 4.0), (0.0, 0.0, 2.8), (math.pi, 0.0, 0.0), ROOM_CUTS, mats["ceiling"])
    )
    # The north wall has a window opening, so the sun can enter.
    targets.append(
        plane("wall_north_left", (2.4, 2.8), (-1.8, 2.0, 1.4), (math.pi / 2.0, 0.0, 0.0), ROOM_CUTS, mats["plaster"])
    )
    targets.append(
        plane("wall_north_right", (2.4, 2.8), (1.8, 2.0, 1.4), (math.pi / 2.0, 0.0, 0.0), ROOM_CUTS, mats["plaster"])
    )
    targets.append(
        plane("wall_north_below", (1.2, 1.0), (0.0, 2.0, 0.5), (math.pi / 2.0, 0.0, 0.0), ROOM_CUTS, mats["plaster"])
    )
    targets.append(
        plane("wall_north_above", (1.2, 0.8), (0.0, 2.0, 2.4), (math.pi / 2.0, 0.0, 0.0), ROOM_CUTS, mats["plaster"])
    )
    targets.append(
        plane("wall_south", (6.0, 2.8), (0.0, -2.0, 1.4), (-math.pi / 2.0, 0.0, 0.0), ROOM_CUTS, mats["plaster"])
    )
    targets.append(
        plane("wall_east", (4.0, 2.8), (3.0, 0.0, 1.4), (-math.pi / 2.0, 0.0, math.pi / 2.0), ROOM_CUTS, mats["plaster"])
    )
    targets.append(
        plane("wall_west", (4.0, 2.8), (-3.0, 0.0, 1.4), (math.pi / 2.0, 0.0, math.pi / 2.0), ROOM_CUTS, mats["plaster"])
    )

    targets.append(box("table_top", (1.4, 0.8, 0.06), (0.5, 0.0, 0.75), FURNITURE_CUTS, mats["oak"]))
    for index, (x, y) in enumerate(((0.0, -0.32), (1.0, -0.32), (0.0, 0.32), (1.0, 0.32)), 1):
        targets.append(
            box(f"table_leg_{index}", (0.06, 0.06, 0.72), (x, y, 0.36), FURNITURE_CUTS, mats["oak"])
        )

    for index, (x, y, z) in enumerate(
        [
            (-2.3, -1.3, 0.25),
            (-2.3, -0.7, 0.25),
            (-2.3, -1.0, 0.75),
            (2.3, 1.2, 0.25),
            (2.3, 1.2, 0.75),
            (2.6, -1.2, 0.25),
        ],
        1,
    ):
        targets.append(box(f"crate_{index}", (0.5, 0.5, 0.5), (x, y, z), FURNITURE_CUTS, mats["oak"]))

    targets.append(box("shelf_board_1", (1.6, 0.3, 0.04), (-1.2, 1.82, 1.2), FURNITURE_CUTS, mats["oak"]))
    targets.append(box("shelf_board_2", (1.6, 0.3, 0.04), (-1.2, 1.82, 1.7), FURNITURE_CUTS, mats["oak"]))
    targets.append(box("shelf_side_1", (0.04, 0.3, 0.6), (-2.0, 1.82, 1.45), FURNITURE_CUTS, mats["oak"]))
    targets.append(box("shelf_side_2", (0.04, 0.3, 0.6), (-0.4, 1.82, 1.45), FURNITURE_CUTS, mats["oak"]))

    targets.append(box("bench_seat", (1.2, 0.4, 0.06), (1.6, -1.7, 0.45), FURNITURE_CUTS, mats["oak"]))
    targets.append(box("bench_back", (1.2, 0.06, 0.4), (1.6, -1.88, 0.72), FURNITURE_CUTS, mats["oak"]))
    for index, x in enumerate((1.05, 2.15), 1):
        targets.append(box(f"bench_leg_{index}", (0.06, 0.36, 0.42), (x, -1.7, 0.21), FURNITURE_CUTS, mats["oak"]))

    targets.append(plane("rug", (1.8, 1.1), (0.5, 0.0, 0.002), (0.0, 0.0, 0.0), 16, mats["cloth"]))

    targets.append(box("plinth", (0.3, 0.3, 0.06), (0.85, 0.2, 0.81), FURNITURE_CUTS, mats["marble"]))
    targets.append(cylinder("vase", 0.11, 0.32, (0.85, 0.2, 0.99), mats["ceramic"]))
    targets.append(cylinder("candlestick", 0.035, 0.24, (0.15, -0.2, 0.91), mats["brass"]))
    targets.append(box("toolbox", (0.5, 0.28, 0.24), (-1.6, -1.2, 0.12), FURNITURE_CUTS, mats["steel"]))
    targets.append(cylinder("iron_pot", 0.18, 0.28, (2.1, 0.9, 0.14), mats["iron"]))
    targets.append(cylinder("copper_kettle", 0.14, 0.2, (2.1, 0.9, 0.4), mats["copper"]))
    targets.append(box("label_crate", (0.01, 0.24, 0.16), (2.33, -1.2, 0.32), 4, mats["label"]))

    blockers.append(box("glass_pane", (0.02, 0.6, 0.8), (-0.5, -1.6, 0.95), FURNITURE_CUTS, mats["glass"]))
    blockers.append(box("varnish_box", (0.35, 0.35, 0.35), (-0.7, 1.4, 0.18), FURNITURE_CUTS, mats["varnish"]))
    blockers.append(box("emissive_panel", (0.02, 0.5, 0.35), (2.97, 0.0, 1.9), 4, mats["emissive"]))
    blockers.append(box("column", (0.3, 0.3, 2.8), (2.5, 1.5, 1.4), 4, mats["column"]))

    return targets, blockers


def fit_to_cell(obj, index, cells, margin):
    layer = obj.data.uv_layers.get("LightMap")
    if layer is None:
        return
    us = [loop.uv[0] for loop in layer.data]
    vs = [loop.uv[1] for loop in layer.data]
    min_u, max_u = min(us), max(us)
    min_v, max_v = min(vs), max(vs)
    span_u = max(max_u - min_u, 1e-6)
    span_v = max(max_v - min_v, 1e-6)
    cell = 1.0 / cells
    scale = min((cell - 2.0 * margin) / span_u, (cell - 2.0 * margin) / span_v)
    column = index % cells
    row = index // cells
    for loop in layer.data:
        loop.uv = (
            (loop.uv[0] - min_u) * scale + column * cell + margin,
            (loop.uv[1] - min_v) * scale + row * cell + margin,
        )


def pack_atlas(objects):
    cells = int(math.ceil(math.sqrt(len(objects))))
    margin = 0.01
    for index, obj in enumerate(sorted(objects, key=lambda value: value.name)):
        fit_to_cell(obj, index, cells, margin)


def yup(point):
    """Turn a Blender Z-up point or vector into the glTF Y-up frame."""

    return [round(point[0], 6), round(point[2], 6), round(-point[1], 6)]


def add_light(
    name,
    kind,
    location,
    energy,
    color,
    radius=0.0,
    target=None,
    cone=None,
    blend=None,
    shadow=True,
    light_range=None,
):
    data = bpy.data.lights.new(name, type=kind)
    data.energy = energy
    data.color = color
    data.use_shadow = shadow
    if kind in {"POINT", "SPOT", "AREA"}:
        data.shadow_soft_size = radius
    if kind == "SPOT":
        data.spot_size = math.radians(cone)
        data.spot_blend = blend
    if light_range is not None:
        data.use_custom_distance = True
        data.cutoff_distance = light_range
    obj = bpy.data.objects.new(name, data)
    bpy.context.scene.collection.objects.link(obj)
    obj.location = location
    if target is not None:
        direction = Vector(target) - Vector(location)
        obj.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()
    return obj


def add_sun(name, direction, energy, color):
    data = bpy.data.lights.new(name, type="SUN")
    data.energy = energy
    data.color = color
    data.use_shadow = True
    data.angle = math.radians(1.0)
    obj = bpy.data.objects.new(name, data)
    bpy.context.scene.collection.objects.link(obj)
    obj.rotation_euler = Vector(direction).to_track_quat("-Z", "Y").to_euler()
    return obj


def add_area(name, location, rotation, width, height, energy, color):
    data = bpy.data.lights.new(name, type="AREA")
    data.shape = "RECTANGLE"
    data.size = width
    data.size_y = height
    data.energy = energy
    data.color = color
    data.use_shadow = True
    obj = bpy.data.objects.new(name, data)
    bpy.context.scene.collection.objects.link(obj)
    obj.location = location
    obj.rotation_euler = rotation
    return obj


def build_lights():
    lights = []
    lights.append(add_light("key", "POINT", (1.2, 0.6, 2.4), 800.0, (1.0, 0.82, 0.62), radius=0.06))
    lights.append(add_light("fill", "POINT", (-1.2, -0.6, 2.4), 500.0, (0.72, 0.84, 1.0), radius=0.20))
    lights.append(
        add_light("spot_north", "SPOT", (0.0, 1.8, 2.5), 300.0, (1.0, 0.90, 0.75), radius=0.03, target=(0.5, 0.0, 0.75), cone=50.0, blend=0.5)
    )
    lights.append(
        add_light("spot_east", "SPOT", (2.2, -1.4, 2.3), 250.0, (0.80, 0.90, 1.0), radius=0.03, target=(0.5, 0.0, 0.75), cone=55.0, blend=0.45)
    )
    lights.append(
        add_light("accent_spot", "SPOT", (-2.4, -1.7, 2.5), 120.0, (1.0, 0.35, 0.75), radius=0.02, target=(-2.0, 1.8, 1.4), cone=30.0, blend=0.2)
    )
    lights.append(
        add_light("range_lamp", "POINT", (-2.0, -1.3, 1.1), 60.0, (1.0, 0.60, 0.20), radius=0.03, light_range=1.2)
    )
    for index, (x, y, color) in enumerate(
        (
            (-2.6, 0.0, (1.0, 0.70, 0.35)),
            (2.6, 0.0, (0.50, 0.95, 0.90)),
            (0.0, -1.6, (0.70, 1.0, 0.60)),
            (0.0, 1.6, (0.80, 0.70, 1.0)),
        ),
        1,
    ):
        lights.append(add_light(f"wash_{index}", "POINT", (x, y, 1.9), 140.0, color, radius=0.04))
    lights.append(
        add_area("area_panel", (-1.5, 0.8, 2.65), (0.0, 0.0, 0.0), 1.2, 0.6, 200.0, (0.75, 0.85, 1.0))
    )
    lights.append(add_sun("sun", (0.20, -1.0, -0.45), 4.0, (1.0, 0.92, 0.78)))
    # A bake-only spill spot: direct and indirect light, no shadow.
    lights.append(
        add_light("spill", "SPOT", (0.0, 0.0, 2.65), 80.0, (1.0, 0.88, 0.70), radius=0.0, target=(0.5, 0.0, 0.0), cone=130.0, blend=0.9, shadow=False)
    )
    return lights


def light_record(obj):
    data = obj.data
    kind = {"POINT": "point", "SPOT": "spot", "SUN": "sun", "AREA": "area"}[data.type]
    record = {
        "name": obj.name,
        "kind": kind,
        "group": "spill" if obj.name == "spill" else "room",
        "color": [round(value, 6) for value in data.color],
        "watts": round(float(data.energy), 6),
        "radius": round(float(getattr(data, "shadow_soft_size", 0.0)), 6),
        "castShadows": bool(data.use_shadow),
    }
    if kind == "sun":
        forward = obj.matrix_world.to_quaternion() @ Vector((0.0, 0.0, -1.0))
        record["direction"] = yup(forward)
    if kind in {"point", "spot", "area"}:
        record["position"] = yup(obj.location)
    if kind == "area":
        record["area"] = [round(float(data.size), 6), round(float(data.size_y), 6)]
        forward = obj.matrix_world.to_quaternion() @ Vector((0.0, 0.0, -1.0))
        record["direction"] = yup(forward)
    if kind == "spot":
        forward = obj.matrix_world.to_quaternion() @ Vector((0.0, 0.0, -1.0))
        record["target"] = yup(obj.location + forward)
        record["spotSizeDeg"] = round(math.degrees(float(data.spot_size)), 6)
        record["spotBlend"] = round(float(data.spot_blend), 6)
    if getattr(data, "use_custom_distance", False):
        record["range"] = round(float(data.cutoff_distance), 6)
    return record


def description(scene_file, size, targets, blockers, lights):
    return {
        "schemaVersion": 0,
        "scene": {"file": scene_file, "unitScale": 1.0},
        "pages": [
            {
                "name": "demo",
                "width": size,
                "height": size,
                "uvSet": 1,
                "targets": targets,
                "blockers": blockers,
                "noShadowCast": ["rug"],
            }
        ],
        "lights": [light_record(obj) for obj in lights],
        "groups": [
            {"name": "room", "mode": "indirect"},
            {"name": "spill", "mode": "direct-indirect"},
        ],
        "direction": {
            "lights": ["key", "fill", "spot_north", "spot_east", "sun"],
            "weighting": "luminance",
            "size": DIRECTION_SIZE,
        },
        "settings": {
            "samples": 256,
            "bounces": 10,
            "diffuseBounces": 8,
            "indirectClamp": 1.0,
            "seed": 1,
            "gain": 1.0,
            "denoise": False,
        },
        "sources": {},
    }


def main():
    output = parse_args()
    os.makedirs(output, exist_ok=True)
    clear_scene()
    mats = build_materials(os.path.join(output, TEXTURE_DIR))
    targets, blockers = build_room(mats)
    pack_atlas(targets)
    lights = build_lights()

    scene_file = "demo-room.glb"
    bpy.ops.export_scene.gltf(
        filepath=os.path.join(output, scene_file),
        export_format="GLB",
        use_selection=False,
        export_apply=True,
        export_texcoords=True,
        export_normals=True,
        export_cameras=False,
        export_lights=True,
        export_materials="EXPORT",
        export_yup=True,
    )

    target_names = sorted(obj.name for obj in targets)
    blocker_names = sorted(obj.name for obj in blockers)
    for size, name in ((PAGE_SIZE, "demo-room.bake.json"), (4096, "demo-room-4096.bake.json")):
        document = description(scene_file, size, target_names, blocker_names, lights)
        with open(os.path.join(output, name), "w", encoding="utf-8") as handle:
            json.dump(document, handle, indent="\t")
            handle.write("\n")

    triangles = 0
    for obj in bpy.context.scene.objects:
        if obj.type != "MESH":
            continue
        obj.data.calc_loop_triangles()
        triangles += len(obj.data.loop_triangles)

    with open(os.path.join(output, "README.md"), "w", encoding="utf-8") as handle:
        handle.write(
            "# Demo room\n\n"
            "A synthetic interior that the tests, benchmarks and pictures use. "
            "It carries a second UV set for the light map, materials for the "
            "baker and the engine to read, and a bake description beside it. "
            "No game asset is part of it.\n\n"
            f"- Geometry: {len(targets)} targets and {len(blockers)} blockers, {triangles} triangles.\n"
            "- Materials: matte plaster and cloth, textured oak with a normal map, ceramic, "
            "marble, brass, steel with a metallic-roughness map, iron, copper, glass, a "
            "clearcoated box, an emissive panel and an alpha-masked label.\n"
            "- Lights: point, spot, sun, area and a range-limited point, with warm, cool and "
            "accent colours, plus a shadowless bake-only spill.\n"
            f"- Pages: {PAGE_SIZE} and 4096 texels a side.\n\n"
            "Regenerate it with:\n\n"
            "```sh\n"
            "blender --background --python scripts/scenes/demo_room.py -- fixtures/demo\n"
            "```\n"
        )

    print(
        f"DEMO_SCENE {json.dumps({'targets': len(targets), 'blockers': len(blockers), 'triangles': triangles, 'output': output})}"
    )


if __name__ == "__main__":
    main()

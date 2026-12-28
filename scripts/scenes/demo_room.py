"""Builds the demo scene that lives in this repository.

Run it with Blender 5.3 or newer, headless:

    blender --background --python scripts/scenes/demo_room.py -- fixtures/demo

It writes `demo-room.glb`, `demo-room.bake.json`, a 4096-page variant of the
same description, the textures the materials use, and a short README.

`--self-test` checks, without Blender, that the committed descriptions carry the
pages, groups and settings that this script writes.

The scene is a material and lighting testbed:

- matte plaster and cloth, textured oak with a normal map;
- ceramic, marble and a clearcoated box;
- brass, steel with a metallic-roughness map, iron and copper;
- a glass pane with transmission, an emissive panel and an alpha-blended label;
- point, spot, sun and area lights, with warm, cool and accent colours;
- a range-limited point, a shadowless bake-only spill and a shadowless decal.

Nothing here comes from a game project. The geometry, the materials, the
textures, the lights and the description are made by this script.
"""

import json
import math
import os
import struct
import sys
import zlib

try:
    import bpy
    import numpy as np
    from mathutils import Vector
except ModuleNotFoundError:
    # The self-test runs without Blender; a build needs all three.
    bpy = None

ROOM_CUTS = 96
FURNITURE_CUTS = 8
PAGE_SIZE = 2048
SCENE_FILE = "demo-room.glb"
# Each description and its page side.
DESCRIPTIONS = {"demo-room.bake.json": PAGE_SIZE, "demo-room-4096.bake.json": 4096}
TEXTURE_SIZE = 256
TEXTURE_DIR = "textures"

# The light-map charts are packed for the coarsest page a consumer samples:
# the footprint tests rasterise the page at this side. A texel is chart only
# when its centre is inside a triangle or holds a triangle's centroid, so a
# chart whose triangles are thin against that page's lattice leaves texels
# that the mask does not claim. The floor and the pack gap follow the room
# repair: a chart is widened until its thinnest triangle keeps two texels of
# altitude, a chart no wider than the fragile limit is widened as a whole,
# and packed charts keep a fixed gap.
FOOTPRINT_PAGE = 256
MIN_CHART_ALTITUDE_TEXELS = 2.0
FRAGILE_CHART_TEXELS = 64.0
PACK_GAP_TEXELS = 2.5
# Distinct surfaces must not lie on one another: a ray grazing the contact
# would meet two triangles at the same point, and the two paths can pick
# different ones. Every object that rests on another is lifted clear by this
# gap, which is invisible at the scene's scale.
CONTACT_GAP = 0.001
# The daylight sources. They join a direct pass, so their light enters the map
# rather than only the bounces; the night description removes every one of them.
DAYLIGHT_LIGHTS = ("sun", "window_sky")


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
        island_margin=0.10,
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


def optimise_png(path):
    """Rewrite a PNG's deflate stream at the highest zlib level, losslessly."""
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        return
    offset = 8
    chunks = []
    packed = b""
    while offset < len(data):
        length, kind = struct.unpack(">I4s", data[offset : offset + 8])
        payload = data[offset + 8 : offset + 8 + length]
        offset += 12 + length
        if kind == b"IDAT":
            packed += payload
        chunks.append((kind, payload))
    if not packed:
        return
    image_data = zlib.compress(zlib.decompress(packed), 9)
    out = bytearray(b"\x89PNG\r\n\x1a\n")
    written = False
    for kind, payload in chunks:
        if kind == b"IDAT":
            if written:
                continue
            payload = image_data
            written = True
        out.extend(struct.pack(">I", len(payload)))
        out.extend(kind)
        out.extend(payload)
        out.extend(struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF))
    if not written:
        return
    with open(path, "wb") as handle:
        handle.write(bytes(out))


def save_texture(
    name, pixels, directory, non_color=False, size=TEXTURE_SIZE, compress=False
):
    image = bpy.data.images.new(name, width=size, height=size, alpha=True)
    if non_color:
        image.colorspace_settings.name = "Non-Color"
    image.pixels.foreach_set(pixels)
    path = os.path.join(directory, f"{name}.png")
    image.filepath_raw = path
    image.file_format = "PNG"
    image.save()
    if compress:
        optimise_png(path)
    return image


def make_textures(directory, sizes=None, detail=False, compress=False):
    """Build the procedural textures.

    ``sizes`` gives a side in pixels for any texture that needs a different
    resolution than the base; the rest keep the base side. A larger side keeps
    the pattern's scale and adds a fine grain that the base side cannot resolve.
    """
    sizes = sizes or {}
    os.makedirs(directory, exist_ok=True)
    textures = {}

    wood_size = sizes.get("wood", TEXTURE_SIZE)

    def wood(x, y):
        gx = x * TEXTURE_SIZE / wood_size
        gy = y * TEXTURE_SIZE / wood_size
        grain = 0.5 + 0.5 * math.sin(
            gx * 0.14 + 3.0 * math.sin(gy * 0.03) + 2.0 * math.sin((gx + gy) * 0.02)
        )
        tone = (0.28 + 0.14 * grain, 0.16 + 0.09 * grain, 0.08 + 0.05 * grain)
        if detail and wood_size > TEXTURE_SIZE:
            fine = 0.5 + 0.5 * math.sin(gx * 9.0 + 2.0 * math.sin(gy * 0.9))
            tone = tuple(value * (0.90 + 0.10 * fine) for value in tone)
        return (*tone, 1.0)

    textures["wood"] = save_texture(
        "wood",
        [
            component
            for y in range(wood_size)
            for x in range(wood_size)
            for component in wood(x, y)
        ],
        directory,
        size=wood_size,
        compress=compress,
    )

    cloth_size = sizes.get("cloth", TEXTURE_SIZE)

    def cloth(x, y):
        gx = x * TEXTURE_SIZE / cloth_size
        gy = y * TEXTURE_SIZE / cloth_size
        weave = 0.5 + 0.5 * math.sin(gx * 1.7) * math.sin(gy * 1.7)
        fleck = 0.03 * math.sin(gx * 0.4 + gy * 0.7)
        return (
            0.09 + 0.06 * weave + fleck,
            0.20 + 0.10 * weave + fleck,
            0.14 + 0.07 * weave + fleck,
            1.0,
        )

    textures["cloth"] = save_texture(
        "cloth",
        [
            component
            for y in range(cloth_size)
            for x in range(cloth_size)
            for component in cloth(x, y)
        ],
        directory,
        size=cloth_size,
        compress=compress,
    )

    marble_size = sizes.get("marble", TEXTURE_SIZE)

    def marble(x, y):
        gx = x * TEXTURE_SIZE / marble_size
        gy = y * TEXTURE_SIZE / marble_size
        vein = abs(
            math.sin(gx * 0.03 + 4.0 * math.sin(gy * 0.05) + 0.4 * math.sin((gx - gy) * 0.09))
        )
        tone = 0.72 + 0.16 * vein
        return (tone, tone * 0.97, tone * 0.92, 1.0)

    textures["marble"] = save_texture(
        "marble",
        [
            component
            for y in range(marble_size)
            for x in range(marble_size)
            for component in marble(x, y)
        ],
        directory,
        size=marble_size,
        compress=compress,
    )

    metal_size = sizes.get("metal_orm", TEXTURE_SIZE)

    def brushed(x, y):
        gx = x * TEXTURE_SIZE / metal_size
        gy = y * TEXTURE_SIZE / metal_size
        line = 0.5 + 0.5 * math.sin(gy * 1.9 + 0.6 * math.sin(gx * 0.05))
        return (1.0, 0.18 + 0.45 * line, 1.0, 1.0)

    textures["metal_orm"] = save_texture(
        "metal_orm",
        [
            component
            for y in range(metal_size)
            for x in range(metal_size)
            for component in brushed(x, y)
        ],
        directory,
        non_color=True,
        size=metal_size,
        compress=compress,
    )

    normal_size = sizes.get("wood_normal", TEXTURE_SIZE)

    def wood_normal(x, y):
        gx = x * TEXTURE_SIZE / normal_size
        gy = y * TEXTURE_SIZE / normal_size
        slope_x = 0.10 * math.sin(gx * 0.14 + 3.0 * math.sin(gy * 0.03))
        slope_y = 0.06 * math.sin(gy * 0.2 + gx * 0.04)
        if detail and normal_size > TEXTURE_SIZE:
            slope_x += 0.05 * math.sin(gx * 9.0 + gy * 0.3)
            slope_y += 0.03 * math.cos(gy * 11.0 + gx * 0.15)
        length = math.sqrt(slope_x * slope_x + slope_y * slope_y + 1.0)
        return (
            0.5 - 0.5 * slope_x / length,
            0.5 - 0.5 * slope_y / length,
            0.5 + 0.5 / length,
            1.0,
        )

    textures["wood_normal"] = save_texture(
        "wood_normal",
        [
            component
            for y in range(normal_size)
            for x in range(normal_size)
            for component in wood_normal(x, y)
        ],
        directory,
        non_color=True,
        size=normal_size,
        compress=compress,
    )

    cloth_normal_size = sizes.get("cloth_normal", TEXTURE_SIZE)

    def cloth_normal(x, y):
        gx = x * TEXTURE_SIZE / cloth_normal_size
        gy = y * TEXTURE_SIZE / cloth_normal_size
        slope_x = 0.25 * math.cos(gx * 1.7) * math.sin(gy * 1.7)
        slope_y = 0.25 * math.sin(gx * 1.7) * math.cos(gy * 1.7)
        length = math.sqrt(slope_x * slope_x + slope_y * slope_y + 1.0)
        return (
            0.5 - 0.5 * slope_x / length,
            0.5 - 0.5 * slope_y / length,
            0.5 + 0.5 / length,
            1.0,
        )

    textures["cloth_normal"] = save_texture(
        "cloth_normal",
        [
            component
            for y in range(cloth_normal_size)
            for x in range(cloth_normal_size)
            for component in cloth_normal(x, y)
        ],
        directory,
        non_color=True,
        size=cloth_normal_size,
        compress=compress,
    )

    label_size = sizes.get("label", TEXTURE_SIZE)

    def label(x, y):
        dx = (x - label_size / 2.0) / (label_size * 0.34)
        dy = (y - label_size / 2.0) / (label_size * 0.34)
        radius = math.sqrt(dx * dx + dy * dy)
        if radius <= 1.0:
            tone = 0.88 if radius < 0.82 else 0.55
            return (tone, tone * 0.78, tone * 0.38, 1.0)
        return (0.0, 0.0, 0.0, 0.0)

    textures["label"] = save_texture(
        "label",
        [
            component
            for y in range(label_size)
            for x in range(label_size)
            for component in label(x, y)
        ],
        directory,
        size=label_size,
        compress=compress,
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


def build_materials(directory, sizes=None, detail=False, compress=False):
    textures = make_textures(directory, sizes, detail, compress)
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

    targets.append(
        box("table_top", (1.4, 0.8, 0.06), (0.5, 0.0, 0.75 + 2.0 * CONTACT_GAP), FURNITURE_CUTS, mats["oak"])
    )
    for index, (x, y) in enumerate(((0.0, -0.32), (1.0, -0.32), (0.0, 0.32), (1.0, 0.32)), 1):
        targets.append(
            box(f"table_leg_{index}", (0.06, 0.06, 0.72), (x, y, 0.36 + CONTACT_GAP), FURNITURE_CUTS, mats["oak"])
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
        lift = CONTACT_GAP if z < 0.5 else 2.0 * CONTACT_GAP
        targets.append(box(f"crate_{index}", (0.5, 0.5, 0.5), (x, y, z + lift), FURNITURE_CUTS, mats["oak"]))

    shelf_depth = 0.3 - 2.0 * CONTACT_GAP
    targets.append(box("shelf_board_1", (1.6, shelf_depth, 0.04), (-1.2, 1.82, 1.2), FURNITURE_CUTS, mats["oak"]))
    targets.append(box("shelf_board_2", (1.6, shelf_depth, 0.04), (-1.2, 1.82, 1.7), FURNITURE_CUTS, mats["oak"]))
    targets.append(box("shelf_side_1", (0.04, 0.3, 0.6), (-2.0, 1.82, 1.45), FURNITURE_CUTS, mats["oak"]))
    targets.append(box("shelf_side_2", (0.04, 0.3, 0.6), (-0.4, 1.82, 1.45), FURNITURE_CUTS, mats["oak"]))

    targets.append(box("bench_seat", (1.2, 0.4, 0.06), (1.6, -1.7, 0.45 + 2.0 * CONTACT_GAP), FURNITURE_CUTS, mats["oak"]))
    targets.append(box("bench_back", (1.2, 0.06, 0.4), (1.6, -1.88, 0.72), FURNITURE_CUTS, mats["oak"]))
    for index, x in enumerate((1.05, 2.15), 1):
        targets.append(
            box(f"bench_leg_{index}", (0.06, 0.36, 0.42), (x, -1.7, 0.21 + CONTACT_GAP), FURNITURE_CUTS, mats["oak"])
        )

    targets.append(plane("rug", (1.8, 1.1), (0.5, 0.0, 0.002), (0.0, 0.0, 0.0), 16, mats["cloth"]))

    targets.append(box("plinth", (0.3, 0.3, 0.06), (0.85, 0.2, 0.81 + 3.0 * CONTACT_GAP), FURNITURE_CUTS, mats["marble"]))
    targets.append(cylinder("vase", 0.11, 0.32, (0.85, 0.2, 0.99 + 3.0 * CONTACT_GAP), mats["ceramic"]))
    targets.append(cylinder("candlestick", 0.035, 0.24, (0.15, -0.2, 0.91 + 2.0 * CONTACT_GAP), mats["brass"]))
    targets.append(box("toolbox", (0.5, 0.28, 0.24), (-1.6, -1.2, 0.12 + CONTACT_GAP), FURNITURE_CUTS, mats["steel"]))
    targets.append(cylinder("iron_pot", 0.18, 0.28, (2.1, 0.55, 0.14 + CONTACT_GAP), mats["iron"]))
    targets.append(cylinder("copper_kettle", 0.14, 0.2, (2.1, 0.55, 0.4 + CONTACT_GAP), mats["copper"]))
    targets.append(box("label_crate", (0.01, 0.24, 0.16), (2.33, -1.2, 0.32), 4, mats["label"]))

    blockers.append(box("glass_pane", (0.02, 0.6, 0.8), (-0.5, -1.6, 0.95), FURNITURE_CUTS, mats["glass"]))
    blockers.append(box("varnish_box", (0.35, 0.35, 0.35), (-0.7, 1.4, 0.18), FURNITURE_CUTS, mats["varnish"]))
    blockers.append(box("emissive_panel", (0.02, 0.5, 0.35), (2.97, 0.0, 1.9), 4, mats["emissive"]))
    blockers.append(
        box("column", (0.3, 0.3, 2.8 - 2.0 * CONTACT_GAP), (2.7, 1.7, 1.4), 4, mats["column"])
    )

    return targets, blockers


def light_uv_values(obj):
    """The light-map UV corners of every loop, as a loop-by-two array."""
    layer = obj.data.uv_layers["LightMap"]
    values = np.empty(len(layer.data) * 2)
    layer.data.foreach_get("uv", values)
    return values.reshape(-1, 2)


def set_light_uv_values(obj, values):
    layer = obj.data.uv_layers["LightMap"]
    layer.data.foreach_set(
        "uv", np.ascontiguousarray(values, dtype=np.float32).reshape(-1)
    )


def loop_triangles(obj):
    """The three loop indices of every triangle, and the polygon it belongs to."""
    mesh = obj.data
    mesh.calc_loop_triangles()
    loops = np.empty(len(mesh.loop_triangles) * 3, dtype=np.int64)
    mesh.loop_triangles.foreach_get("loops", loops)
    polygons = np.empty(len(mesh.loop_triangles), dtype=np.int64)
    mesh.loop_triangles.foreach_get("polygon_index", polygons)
    return loops.reshape(-1, 3), polygons


def triangle_altitudes(triangles):
    """The minimum altitude of each UV triangle, in the array's UV units."""
    edges = np.stack(
        [
            triangles[:, 1] - triangles[:, 0],
            triangles[:, 2] - triangles[:, 1],
            triangles[:, 0] - triangles[:, 2],
        ],
        axis=1,
    )
    lengths = np.linalg.norm(edges, axis=2)
    double_area = np.abs(
        (triangles[:, 1, 0] - triangles[:, 0, 0])
        * (triangles[:, 2, 1] - triangles[:, 0, 1])
        - (triangles[:, 2, 0] - triangles[:, 0, 0])
        * (triangles[:, 1, 1] - triangles[:, 0, 1])
    )
    safe = np.where(lengths > 0.0, lengths, 1.0)
    return np.where(lengths > 0.0, double_area[:, None] / safe, 0.0).min(axis=1)


def widen_uv_triangle(triangles, index, target):
    """Raises one UV triangle's thinnest altitude about its centroid.

    The two corners of the longest edge move one third of the increase and
    the opposite corner moves two thirds, so the centroid holds while the
    triangle reaches the target altitude.
    """
    points = triangles[index]
    lengths = np.linalg.norm(
        [points[1] - points[0], points[2] - points[1], points[0] - points[2]],
        axis=1,
    )
    longest = int(np.argmax(lengths))
    first, second, opposite = longest, (longest + 1) % 3, (longest + 2) % 3
    edge = points[second] - points[first]
    length = float(np.linalg.norm(edge))
    if length == 0.0:
        return False
    normal = np.array([-edge[1], edge[0]]) / length
    at_edge = float(np.dot(points[first], normal))
    at_opposite = float(np.dot(points[opposite], normal))
    if at_opposite < at_edge:
        normal = -normal
        at_edge, at_opposite = -at_edge, -at_opposite
    increase = target - (at_opposite - at_edge)
    if increase <= 0.0:
        return False
    points[first] += normal * (-increase / 3.0)
    points[second] += normal * (-increase / 3.0)
    points[opposite] += normal * (2.0 * increase / 3.0)
    return True


def light_islands(obj, values):
    """Connected charts of the light-map UVs, as loop indices and bounds."""
    mesh = obj.data
    count = len(mesh.polygons)
    loop_start = np.empty(count, dtype=np.int64)
    mesh.polygons.foreach_get("loop_start", loop_start)
    loop_total = np.empty(count, dtype=np.int64)
    mesh.polygons.foreach_get("loop_total", loop_total)
    loop_polygon = np.repeat(np.arange(count), loop_total)
    parent = list(range(count))

    def find(index):
        while parent[index] != index:
            parent[index] = parent[parent[index]]
            index = parent[index]
        return index

    owner = {}
    for loop in range(len(values)):
        key = (round(float(values[loop, 0]), 6), round(float(values[loop, 1]), 6))
        polygon = int(loop_polygon[loop])
        first = owner.setdefault(key, polygon)
        if first != polygon:
            a, b = find(first), find(polygon)
            if a != b:
                parent[b] = a
    groups = {}
    for polygon in range(count):
        groups.setdefault(find(polygon), []).append(polygon)
    islands = []
    for polygons in groups.values():
        loops = np.concatenate(
            [
                np.arange(int(loop_start[p]), int(loop_start[p] + loop_total[p]))
                for p in polygons
            ]
        )
        corners = values[loops]
        low = corners.min(axis=0)
        high = corners.max(axis=0)
        islands.append(
            {
                "obj": obj,
                "loops": loops,
                "polys": np.asarray(polygons, dtype=np.int64),
                "lo": low,
                "w": float(high[0] - low[0]),
                "h": float(high[1] - low[1]),
            }
        )
    return islands


def uv_figures(obj):
    """The light-map area and the world area that one object's UVs cover."""
    mesh = obj.data
    loops, _ = loop_triangles(obj)
    triangles = light_uv_values(obj)[loops]
    uv_area = float(
        (
            0.5
            * np.abs(
                (triangles[:, 1, 0] - triangles[:, 0, 0])
                * (triangles[:, 2, 1] - triangles[:, 0, 1])
                - (triangles[:, 2, 0] - triangles[:, 0, 0])
                * (triangles[:, 1, 1] - triangles[:, 0, 1])
            )
        ).sum()
    )
    loop_vertex = np.empty(len(mesh.loops), dtype=np.int64)
    mesh.loops.foreach_get("vertex_index", loop_vertex)
    vertices = np.empty(len(mesh.vertices) * 3)
    mesh.vertices.foreach_get("co", vertices)
    matrix = np.array(obj.matrix_world)
    world = (
        vertices.reshape(-1, 3) @ matrix[:3, :3].T + matrix[:3, 3]
    )[loop_vertex[loops]]
    world_area = float(
        (
            0.5
            * np.linalg.norm(
                np.cross(world[:, 1] - world[:, 0], world[:, 2] - world[:, 0]),
                axis=1,
            )
        ).sum()
    )
    return uv_area, world_area


def equalise_density(objects):
    """Gives every surface one light-map density before the pack.

    Each projection fits its own object to a unit square, so the objects
    arrive at different densities. The median brings every object's UV area
    per world square metre to one value, and the pack then gives each surface
    the same texel size.
    """
    measured = []
    for obj in objects:
        uv_area, world_area = uv_figures(obj)
        if uv_area <= 0.0 or world_area <= 0.0:
            raise RuntimeError(f"{obj.name} has no light-map area")
        measured.append((obj, uv_area / world_area))
    densities = sorted(density for _, density in measured)
    target = densities[len(densities) // 2]
    for obj, density in measured:
        value = math.sqrt(target / density)
        set_light_uv_values(obj, light_uv_values(obj) * value)


def enforce_chart_altitude(objects):
    """Widens every chart until its thinnest triangle keeps the floor altitude.

    The page's raster claims a texel for a triangle only when the texel's
    centre is inside it, or when the triangle's centroid falls in it. A chart
    whose triangles are thin against the page's lattice leaves a band of
    texels that a secondary hit can land in, so a chart that is thin, or
    small enough to stand alone, is widened until its thinnest triangle spans
    the floor. A chart wider than the fragile limit keeps its thin triangles,
    which its neighbours cover, because widening every sliver would multiply
    the packed area. The UVs are already in page space from the first pack,
    and the pack that follows turns the floor into texels. A collapsed chart
    has no shape to scale, so its thin triangles are widened about their own
    centroids.
    """
    target = MIN_CHART_ALTITUDE_TEXELS / FOOTPRINT_PAGE
    fragile = FRAGILE_CHART_TEXELS / FOOTPRINT_PAGE
    for obj in objects:
        values = light_uv_values(obj)
        loops, polygons = loop_triangles(obj)
        for island in light_islands(obj, values):
            extent = np.array([island["w"], island["h"]])
            if extent.min() >= target and extent.max() >= fragile:
                continue
            centre = island["lo"] + extent * 0.5
            factors = np.ones(2)
            for axis in range(2):
                if extent[axis] < target * (1.0 - 1e-6):
                    factors[axis] = target / extent[axis] if extent[axis] > 0.0 else 1.0
            if np.any(factors != 1.0):
                values[island["loops"]] = (
                    values[island["loops"]] - centre
                ) * factors + centre
                extent *= factors
            selected = loops[np.isin(polygons, island["polys"])]
            if len(selected) == 0:
                continue
            triangles = values[selected]
            worst = float(triangle_altitudes(triangles).min())
            if worst >= target * (1.0 - 1e-6):
                continue
            if worst <= 0.0:
                altitudes = triangle_altitudes(triangles)
                for index in np.nonzero(altitudes < target)[0]:
                    widen_uv_triangle(triangles, int(index), target)
                values[selected] = triangles
            elif extent.max() < fragile:
                factor = target / worst
                values[island["loops"]] = (
                    values[island["loops"]] - centre
                ) * factor + centre
        set_light_uv_values(obj, values)


def pack_charts(objects):
    """Packs every chart into the page at one scale and returns that scale.

    The shelves fill from one page corner with a fixed gap between charts, and
    a binary search finds the largest uniform scale at which every island fits.
    """
    islands = []
    for obj in sorted(objects, key=lambda value: value.name):
        islands.extend(light_islands(obj, light_uv_values(obj)))
    margin = PACK_GAP_TEXELS / FOOTPRINT_PAGE

    def place(scale):
        order = sorted(
            range(len(islands)),
            key=lambda index: (
                -islands[index]["h"] * scale,
                -islands[index]["w"] * scale,
                index,
            ),
        )
        places = {}
        x, y, shelf = margin, margin, 0.0
        for index in order:
            width = islands[index]["w"] * scale
            height = islands[index]["h"] * scale
            if x + width > 1.0 - margin:
                x, y, shelf = margin, y + shelf + margin, 0.0
            if y + height > 1.0 - margin:
                return None
            places[index] = (x, y)
            x += width + margin
            shelf = max(shelf, height)
        return places

    low, high, best, scale = 1e-9, 1e4, None, 0.0
    for _ in range(60):
        middle = math.sqrt(low * high)
        places = place(middle)
        if places is None:
            high = middle
        else:
            low = middle
            best = places
            scale = middle
    if best is None:
        raise RuntimeError("the light-map charts do not fit their page")
    for index, island in enumerate(islands):
        x, y = best[index]
        values = light_uv_values(island["obj"])
        values[island["loops"]] = (
            values[island["loops"]] - island["lo"]
        ) * scale + (x, y)
        set_light_uv_values(island["obj"], values)
    return scale


def pack_atlas(objects):
    equalise_density(objects)
    pack_charts(objects)
    enforce_chart_altitude(objects)
    pack_charts(objects)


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
    lights.append(add_sun("sun", (0.20, -1.0, -0.45), 12.0, (1.0, 0.92, 0.78)))
    # The sky outside the opening, facing into the room through the window.
    lights.append(
        add_area(
            "window_sky",
            (0.0, 2.6, 1.5),
            (-math.pi / 2.0, 0.0, 0.0),
            2.5,
            2.0,
            50.0,
            (0.55, 0.70, 1.0),
        )
    )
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
        "group": (
            "spill"
            if obj.name == "spill"
            else "daylight"
            if obj.name in DAYLIGHT_LIGHTS
            else "room"
        ),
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
        rotation = obj.matrix_world.to_quaternion()
        record["direction"] = yup(rotation @ Vector((0.0, 0.0, -1.0)))
        # The width runs along the lamp's own x axis.
        record["widthDirection"] = yup(rotation @ Vector((1.0, 0.0, 0.0)))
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
            {"name": "daylight", "mode": "direct-indirect"},
        ],
        "settings": {
            "samples": 256,
            "bounces": 10,
            "diffuseBounces": 8,
            "specularTransport": True,
            "premultiplyAlpha": False,
            "glossyBounces": 8,
            "indirectClamp": 0.0,
            "seed": 1,
            "gain": 1.0,
            "denoise": False,
            "maxOutsideChartShare": 0.01,
            "footprintRingTexels": 8,
            "footprintLoadedSize": 2048,
            "footprintEpsilon": 0.0,
            "footprintTargetEpsilon": 0.001,
        },
        "sources": {},
    }


def self_test():
    fixtures = os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "../../fixtures/demo"
    )
    for name, size in DESCRIPTIONS.items():
        with open(os.path.join(fixtures, name), encoding="utf-8") as handle:
            committed = json.load(handle)
        page = committed["pages"][0]
        written = description(SCENE_FILE, size, page["targets"], page["blockers"], [])
        # Only Blender can build the lights, so their records are not compared.
        written["lights"] = committed["lights"]
        for light in committed["lights"]:
            if light["kind"] == "area" and "widthDirection" not in light:
                raise SystemExit(f"{name}: {light['name']} does not state its roll")
        for key in written.keys() | committed.keys():
            if written.get(key) != committed.get(key):
                raise SystemExit(
                    f"{name}: {key} differs from what this script writes: "
                    f"{committed.get(key)} against {written.get(key)}"
                )
    print("self-test passed")


def main():
    if "--self-test" in sys.argv:
        self_test()
        return
    if bpy is None:
        raise SystemExit("run this script with Blender, or with --self-test")
    output = parse_args()
    os.makedirs(output, exist_ok=True)
    clear_scene()
    mats = build_materials(os.path.join(output, TEXTURE_DIR))
    targets, blockers = build_room(mats)
    pack_atlas(targets)
    lights = build_lights()

    bpy.ops.export_scene.gltf(
        filepath=os.path.join(output, SCENE_FILE),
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
    for name, size in DESCRIPTIONS.items():
        document = description(SCENE_FILE, size, target_names, blocker_names, lights)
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
            "clearcoated box, an emissive panel and an alpha-blended label.\n"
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

"""Builds the demo scene that lives in this repository.

Run it with Blender 5.3 or newer, headless:

    blender --background --python scripts/scenes/demo_room.py -- fixtures/demo

It writes `demo-room.glb`, `demo-room.bake.json`, a 4096-page variant of the
same description, and a short README. The scene is synthetic: a small interior
with a table, crates, a shelf and a bench, lit by point and spot lights. It
carries a second UV set for the light map, so it is a complete baker input.

Nothing here comes from a game project. The geometry, the materials, the lights
and the description are made by this script.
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


def parse_args():
    args = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    output = os.path.abspath(args[0]) if args else os.path.abspath("fixtures/demo")
    return output


def clear_scene():
    bpy.ops.wm.read_factory_settings(use_empty=True)


def material(name, colour, roughness=0.8):
    value = bpy.data.materials.new(name)
    value.use_nodes = True
    shader = value.node_tree.nodes.get("Principled BSDF")
    shader.inputs["Base Color"].default_value = (*colour, 1.0)
    shader.inputs["Roughness"].default_value = roughness
    shader.inputs["Metallic"].default_value = 0.0
    return value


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
    # The light map must be the second set, which glTF calls TEXCOORD_1.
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
    light = ensure_uv_maps(obj)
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
    return light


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


def build_room():
    wall = material("plaster", (0.62, 0.56, 0.48))
    floor_mat = material("oak", (0.34, 0.21, 0.11))
    ceiling_mat = material("ceiling", (0.70, 0.68, 0.62))
    wood = material("table-wood", (0.28, 0.16, 0.08))
    crate = material("crate", (0.40, 0.28, 0.16))
    cloth = material("cloth", (0.16, 0.24, 0.20))
    column_mat = material("column", (0.55, 0.52, 0.46))

    objects = []
    # The room is 6 m by 4 m by 2.8 m. Every surface faces inward.
    objects.append(plane("floor", (6.0, 4.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0), ROOM_CUTS, floor_mat))
    objects.append(
        plane("ceiling", (6.0, 4.0), (0.0, 0.0, 2.8), (math.pi, 0.0, 0.0), ROOM_CUTS, ceiling_mat)
    )
    objects.append(
        plane("wall_north", (6.0, 2.8), (0.0, 2.0, 1.4), (math.pi / 2.0, 0.0, 0.0), ROOM_CUTS, wall)
    )
    objects.append(
        plane("wall_south", (6.0, 2.8), (0.0, -2.0, 1.4), (-math.pi / 2.0, 0.0, 0.0), ROOM_CUTS, wall)
    )
    objects.append(
        plane("wall_east", (4.0, 2.8), (3.0, 0.0, 1.4), (0.0, math.pi / 2.0, 0.0), ROOM_CUTS, wall)
    )
    objects.append(
        plane("wall_west", (4.0, 2.8), (-3.0, 0.0, 1.4), (0.0, -math.pi / 2.0, 0.0), ROOM_CUTS, wall)
    )

    # The table, at the middle of the room.
    objects.append(box("table_top", (1.4, 0.8, 0.06), (0.5, 0.0, 0.75), FURNITURE_CUTS, wood))
    for index, (x, y) in enumerate(((0.0, -0.32), (1.0, -0.32), (0.0, 0.32), (1.0, 0.32)), 1):
        objects.append(
            box(f"table_leg_{index}", (0.06, 0.06, 0.72), (x, y, 0.36), FURNITURE_CUTS, wood)
        )

    # Crates against the walls.
    crates = [
        (-2.3, -1.3, 0.25),
        (-2.3, -0.7, 0.25),
        (-2.3, -1.0, 0.75),
        (2.3, 1.2, 0.25),
        (2.3, 1.2, 0.75),
        (2.6, -1.2, 0.25),
    ]
    for index, (x, y, z) in enumerate(crates, 1):
        objects.append(box(f"crate_{index}", (0.5, 0.5, 0.5), (x, y, z), FURNITURE_CUTS, crate))

    # A shelf on the north wall.
    objects.append(box("shelf_board_1", (1.6, 0.3, 0.04), (-1.2, 1.82, 1.2), FURNITURE_CUTS, wood))
    objects.append(box("shelf_board_2", (1.6, 0.3, 0.04), (-1.2, 1.82, 1.7), FURNITURE_CUTS, wood))
    objects.append(box("shelf_side_1", (0.04, 0.3, 0.6), (-2.0, 1.82, 1.45), FURNITURE_CUTS, wood))
    objects.append(box("shelf_side_2", (0.04, 0.3, 0.6), (-0.4, 1.82, 1.45), FURNITURE_CUTS, wood))

    # A bench on the south wall.
    objects.append(box("bench_seat", (1.2, 0.4, 0.06), (1.6, -1.7, 0.45), FURNITURE_CUTS, wood))
    objects.append(box("bench_back", (1.2, 0.06, 0.4), (1.6, -1.88, 0.72), FURNITURE_CUTS, wood))
    for index, x in enumerate((1.05, 2.15), 1):
        objects.append(box(f"bench_leg_{index}", (0.06, 0.36, 0.42), (x, -1.7, 0.21), FURNITURE_CUTS, wood))

    # A rug: a target that casts no shadow, so it does not darken the floor.
    objects.append(plane("rug", (1.8, 1.1), (0.5, 0.0, 0.002), (0.0, 0.0, 0.0), 16, cloth))

    # A column that blocks light but takes no light map.
    bpy.ops.mesh.primitive_cube_add(size=1.0, location=(2.5, 1.5, 1.4))
    blocker = bpy.context.active_object
    blocker.name = "column"
    blocker.scale = (0.3, 0.3, 2.8)
    apply_scale(blocker)
    subdivide(blocker, 4)
    blocker.data.materials.append(column_mat)
    ensure_uv_maps(blocker)
    planar_light_map(blocker)

    return objects, blocker


def fit_to_cell(obj, index, cells, margin):
    mesh = obj.data
    layer = mesh.uv_layers.get("LightMap")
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
    """Turn a Blender Z-up point into the glTF Y-up frame."""

    return [round(point[0], 6), round(point[2], 6), round(-point[1], 6)]


def add_light(name, kind, location, energy, color, radius=0.0, target=None, cone=None, blend=None, shadow=True):
    data = bpy.data.lights.new(name, type=kind)
    data.energy = energy
    data.color = color
    data.use_shadow = shadow
    if kind in {"POINT", "SPOT", "AREA"}:
        data.shadow_soft_size = radius
    if kind == "SPOT":
        data.spot_size = math.radians(cone)
        data.spot_blend = blend
    obj = bpy.data.objects.new(name, data)
    bpy.context.scene.collection.objects.link(obj)
    obj.location = location
    if target is not None:
        direction = Vector(target) - Vector(location)
        obj.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()
    return obj


def build_lights():
    lights = []
    lights.append(add_light("key", "POINT", (1.2, 0.6, 2.4), 800.0, (1.0, 0.82, 0.62), radius=0.06))
    lights.append(add_light("fill", "POINT", (-1.2, -0.6, 2.4), 500.0, (0.72, 0.84, 1.0), radius=0.06))
    lights.append(
        add_light("spot_north", "SPOT", (0.0, 1.8, 2.5), 300.0, (1.0, 0.9, 0.75), radius=0.03, target=(0.5, 0.0, 0.75), cone=50.0, blend=0.5)
    )
    lights.append(
        add_light("spot_east", "SPOT", (2.2, -1.4, 2.3), 250.0, (1.0, 0.86, 0.68), radius=0.03, target=(0.5, 0.0, 0.75), cone=55.0, blend=0.45)
    )
    for index, (x, y) in enumerate(((-2.6, 0.0), (2.6, 0.0), (0.0, -1.6), (0.0, 1.6)), 1):
        lights.append(add_light(f"wash_{index}", "POINT", (x, y, 1.9), 140.0, (1.0, 0.78, 0.55), radius=0.04))
    # A bake-only spill spot: direct and indirect light, no shadow.
    lights.append(
        add_light("spill", "SPOT", (0.0, 0.0, 2.65), 80.0, (1.0, 0.88, 0.7), radius=0.0, target=(0.5, 0.0, 0.0), cone=130.0, blend=0.9, shadow=False)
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
    if kind in {"point", "spot", "area"}:
        record["position"] = yup(obj.location)
    if kind == "spot":
        forward = obj.matrix_world.to_quaternion() @ Vector((0.0, 0.0, -1.0))
        target = obj.location + forward
        record["target"] = yup(target)
        record["spotSizeDeg"] = round(math.degrees(float(data.spot_size)), 6)
        record["spotBlend"] = round(float(data.spot_blend), 6)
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
            "lights": ["key", "fill", "spot_north", "spot_east"],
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
    objects, blocker = build_room()
    pack_atlas(objects + [blocker])
    lights = build_lights()

    scene_file = "demo-room.glb"
    gltf = os.path.join(output, scene_file)
    bpy.ops.export_scene.gltf(
        filepath=gltf,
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

    targets = sorted(obj.name for obj in objects)
    blockers = [blocker.name]
    for size, name in ((PAGE_SIZE, "demo-room.bake.json"), (4096, "demo-room-4096.bake.json")):
        document = description(scene_file, size, targets, blockers, lights)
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
            "It carries a second UV set for the light map and a bake description beside it. "
            "No game asset is part of it.\n\n"
            f"- Geometry: {len(objects)} targets and one blocker, {triangles} triangles.\n"
            f"- Lights: {len(lights)} point and spot lights, with one bake-only spill spot.\n"
            f"- Pages: {PAGE_SIZE} and 4096 texels a side.\n\n"
            "Regenerate it with:\n\n"
            "```sh\n"
            "blender --background --python scripts/scenes/demo_room.py -- fixtures/demo\n"
            "```\n"
        )

    print(f"DEMO_SCENE {json.dumps({'targets': len(objects), 'triangles': triangles, 'output': output})}")


if __name__ == "__main__":
    main()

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
JSON report with the measured seconds of each pass and the Cycles settings that
the bake ran with.

Cycles is set to the light transport that tandoor traces:

* the indirect clamp is the description's value, because both programs multiply
  it by three to get the limit on a contribution's channel sum; a value above
  zero still cuts differently, because Cycles includes the baked surface's own
  colour in the limited contribution and tandoor does not;
* ``blur_glossy`` is zero, because tandoor has no glossy filter;
* a refraction counts against tandoor's glossy depth, so the transmission depth
  is the glossy depth; Cycles counts the two apart, so a path that mixes them
  can go deeper there;
* a shadow ray crosses at most 16 transparent surfaces in both programs; Cycles
  counts the crossings of a whole path together, tandoor for each segment;
* point and spot lamps are spheres without a soft falloff, and a sun has no
  angular size;
* material textures read the glTF's first UV set, and the bake writes to the
  page's light-map set;
* normal maps and volume absorption are detached, because tandoor reads neither.

The DIFFUSE pass without colour leaves a surface's alpha out, as tandoor does by
default, but it writes zero where the alpha is exactly zero. When ``premultiplyAlpha`` is true, a third pass bakes the targets' own
alpha and the script multiplies the light by it.

``--self-test`` checks these rules without Blender.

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
from types import SimpleNamespace

try:
    import bpy
    import numpy as np
    from mathutils import Matrix, Vector
except ModuleNotFoundError:
    # The self-test runs without Blender; a bake needs all three.
    bpy = None

LINEAR_MAGIC = b"TNDRBAKE"
SCHEMA = os.path.join(
    os.path.dirname(os.path.abspath(__file__)),
    "../../schemas/bake-description.schema.json",
)
# The transparent surfaces that one tandoor ray crosses before it is blocked.
TRANSPARENT_CROSSINGS = 16
# The Principled inputs that a glTF normal map drives.
NORMAL_INPUTS = ("Normal", "Coat Normal")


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
        "--clamp", type=float, help="override the indirect clamp"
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


def blender_axes(point):
    """Turn the components of a glTF y-up vector into Blender's z-up frame."""

    x, y, z = point
    return (x, -z, y)


def blender_up(point):
    """Turn a glTF y-up point or vector into a Blender vector, z up."""

    return Vector(blender_axes(point))


def unit(vector):
    """Scale three components to a length of one."""

    length = math.hypot(*vector)
    return tuple(value / length for value in vector)


def cross(a, b):
    """The cross product of two vectors of three components."""

    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def area_axes(record):
    """The unit x, y and z axes of a rectangle lamp, in Blender's frame.

    A Blender lamp shines along its negative z axis, and its width runs along
    its x axis. A record without a width direction has no roll: its width is
    horizontal, and along x for a lamp that points straight up or down.
    """

    direction = record.get("direction", [0.0, -1.0, 0.0])
    back = unit(tuple(-value for value in blender_axes(direction)))
    if "widthDirection" in record:
        width = blender_axes(record["widthDirection"])
    elif math.hypot(back[0], back[1]) < 1e-4:
        width = (1.0, 0.0, 0.0)
    else:
        width = (-back[1], back[0], 0.0)
    height = unit(cross(back, unit(width)))
    return cross(height, back), height, back


def load_json(path: str) -> dict:
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


def effective_settings(description: dict, overrides: dict) -> dict:
    """The description's settings over the schema's defaults, then overrides."""

    declared = load_json(SCHEMA)["$defs"]["settings"]["properties"]
    settings = {
        name: field["default"]
        for name, field in declared.items()
        if "default" in field
    }
    settings.update(description.get("settings", {}))
    settings.update(
        {name: value for name, value in overrides.items() if value is not None}
    )
    return settings


def cycles_settings(settings: dict) -> dict:
    """The ``scene.cycles`` values that trace what tandoor traces."""

    return {
        "device": "CPU",
        "samples": settings["samples"],
        "use_adaptive_sampling": False,
        "use_denoising": False,
        "seed": settings["seed"],
        "max_bounces": settings["bounces"],
        "diffuse_bounces": settings["diffuseBounces"],
        "glossy_bounces": settings["glossyBounces"],
        "transmission_bounces": settings["glossyBounces"],
        "transparent_max_bounces": TRANSPARENT_CROSSINGS,
        "volume_bounces": 0,
        "blur_glossy": 0.0,
        "caustics_reflective": True,
        "caustics_refractive": True,
        "sample_clamp_direct": 0.0,
        "sample_clamp_indirect": float(settings["indirectClamp"]),
    }


def unsupported_inputs(description: dict, page: dict, settings: dict) -> list[str]:
    """The inputs that change tandoor's map and that this script cannot carry."""

    found = []
    if description["scene"].get("unitScale", 1.0) != 1.0:
        found.append("scene.unitScale")
    if description.get("materials"):
        found.append("materials")
    if page.get("lightGroups"):
        found.append("lightGroups")
    if not settings["specularTransport"]:
        found.append("specularTransport: false")
    return found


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
    if kind in {"point", "spot"}:
        light.shadow_soft_size = float(record.get("radius", 0.0))
        light.use_soft_falloff = False
    if kind == "sun":
        light.angle = 0.0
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
        obj.rotation_euler = Matrix(area_axes(record)).transposed().to_euler()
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


def select_uv_sets(obj, light_map_set: int) -> tuple[str, str]:
    """Bake to the light-map set and let the textures read the first set.

    The bake writes to the active layer. An imported texture on coordinate set
    0 has no UV node and reads the render layer; one on another set names its
    layer itself. Return the names of the light-map and the texture layer.
    """

    layers = obj.data.uv_layers
    if light_map_set >= len(layers):
        raise SystemExit(f"{obj.name} has no UV set {light_map_set}")
    layers.active_index = light_map_set
    layers[0].active_render = True
    return layers[light_map_set].name, layers[0].name


def unlink(tree, socket) -> bool:
    links = list(socket.links)
    for link in links:
        tree.links.remove(link)
    return bool(links)


def detach_unread_inputs(materials) -> tuple[list[str], list[str]]:
    """Unlink the normal maps and the volumes, which tandoor does not read.

    Return the names of the materials that lost a normal map and of those that
    lost a volume.
    """

    normals = []
    volumes = []
    for material in materials:
        if not material.use_nodes:
            continue
        tree = material.node_tree
        for node in tree.nodes:
            if node.type == "BSDF_PRINCIPLED":
                if any([unlink(tree, node.inputs[name]) for name in NORMAL_INPUTS]):
                    normals.append(material.name)
            elif node.type == "OUTPUT_MATERIAL":
                if unlink(tree, node.inputs["Volume"]):
                    volumes.append(material.name)
    return sorted(set(normals)), sorted(set(volumes))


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


def principled_node(material):
    """The Principled node that the glTF importer builds for a material."""

    if material.use_nodes:
        for node in material.node_tree.nodes:
            if node.type == "BSDF_PRINCIPLED":
                return node
    raise SystemExit(f"material {material.name} has no Principled shader")


def show_alpha(material):
    """Make a material emit its own alpha, after the glTF alpha mode."""

    alpha = principled_node(material).inputs["Alpha"]
    tree = material.node_tree
    emission = tree.nodes.new("ShaderNodeEmission")
    if alpha.links:
        tree.links.new(alpha.links[0].from_socket, emission.inputs["Color"])
    else:
        emission.inputs["Color"].default_value = (alpha.default_value,) * 3 + (1.0,)
    for node in tree.nodes:
        if node.type == "OUTPUT_MATERIAL":
            tree.links.new(emission.outputs["Emission"], node.inputs["Surface"])


def bake_alpha(materials):
    """Bake the materials' own alpha to the active images.

    The materials emit their alpha afterwards, so this is the last bake.
    """

    for material in materials:
        show_alpha(material)
    start = time.perf_counter()
    bpy.ops.object.bake(type="EMIT")
    return time.perf_counter() - start


def pixels_of(image, width: int, height: int):
    pixels = np.empty(width * height * 4, dtype=np.float32)
    image.pixels.foreach_get(pixels)
    return pixels.reshape(height, width, 4)


def set_pixels(image, pixels):
    image.pixels.foreach_set(pixels.reshape(-1).astype(np.float32))


def apply_cycles_settings(scene, values: dict) -> dict:
    """Set the values and return what Blender kept."""

    scene.render.engine = "CYCLES"
    for name, value in values.items():
        setattr(scene.cycles, name, value)
    return {name: getattr(scene.cycles, name) for name in values}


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


def report_notes(normal_maps: list[str], volumes: list[str]) -> list[str]:
    notes = []
    if normal_maps:
        notes.append(
            "Normal maps are detached, because tandoor does not apply them: "
            + ", ".join(normal_maps)
        )
    if volumes:
        notes.append(
            "Volume absorption is detached, because tandoor does not apply it: "
            + ", ".join(volumes)
        )
    return notes


def self_test():
    """Check the rules in the module text with stand-ins for Blender's data."""

    description = {
        "scene": {"file": "a.glb"},
        "settings": {"glossyBounces": 6, "indirectClamp": 1.5, "seed": 3},
    }
    page = {"name": "a"}

    settings = effective_settings(description, {"samples": 7, "seed": None})
    schema = load_json(SCHEMA)["$defs"]["settings"]["properties"]
    assert settings["samples"] == 7, "an override replaces the setting"
    assert settings["seed"] == 3, "an absent override keeps the setting"
    assert settings["bounces"] == schema["bounces"]["default"]
    assert effective_settings(description, {"bounces": 0})["bounces"] == 0
    assert settings["premultiplyAlpha"] is False, "the light is stored without alpha"

    values = cycles_settings(settings)
    assert values["sample_clamp_indirect"] == 1.5, "the clamp is passed unscaled"
    assert values["sample_clamp_direct"] == 0.0
    assert values["blur_glossy"] == 0.0
    assert values["glossy_bounces"] == values["transmission_bounces"] == 6
    assert values["transparent_max_bounces"] == 16
    scene = SimpleNamespace(render=SimpleNamespace(), cycles=SimpleNamespace())
    assert apply_cycles_settings(scene, values) == values
    assert scene.render.engine == "CYCLES"

    assert unsupported_inputs(description, page, settings) == []
    refused = {
        "scene": {"file": "a.glb", "unitScale": 0.01},
        "materials": {"a": {"roughness": 1.0}},
    }
    assert unsupported_inputs(
        refused, {"lightGroups": ["a"]}, {**settings, "specularTransport": False}
    ) == ["scene.unitScale", "materials", "lightGroups", "specularTransport: false"]

    def axes(direction, width=None):
        record = {"direction": direction}
        if width is not None:
            record["widthDirection"] = width
        return [tuple(round(v, 6) + 0.0 for v in axis) for axis in area_axes(record)]

    x, y, z = (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)
    # The records are y up and the axes are z up.
    assert axes([0.0, -1.0, 0.0]) == [x, y, z], "a lamp that points down has no roll"
    assert axes([0.0, 0.0, -2.0])[0] == x, "a lamp on a wall keeps its width level"
    assert axes([0.0, -1.0, 0.0], [0.0, -5.0, -2.0])[0] == y, "the roll is kept"
    assert axes([0.0, 0.0, -1.0], [0.0, 1.0, 0.0])[0] == z, "an upright width"

    class Layers(list):
        active_index = 0

    layers = Layers(
        SimpleNamespace(name=name, active_render=False) for name in ("uv", "map")
    )
    mesh = SimpleNamespace(name="a", data=SimpleNamespace(uv_layers=layers))
    assert select_uv_sets(mesh, 1) == ("map", "uv")
    assert layers.active_index == 1, "the bake writes to the light-map set"
    assert layers[0].active_render and not layers[1].active_render
    try:
        select_uv_sets(mesh, 2)
    except SystemExit:
        pass
    else:
        raise AssertionError("a missing light-map set must be refused")

    def socket(*links):
        return SimpleNamespace(links=list(links))

    links = {"normal", "coat", "volume", "colour"}
    principled = {
        "Normal": socket("normal"),
        "Coat Normal": socket("coat"),
        "Base Color": socket("colour"),
    }
    material = SimpleNamespace(
        name="oak",
        use_nodes=True,
        node_tree=SimpleNamespace(
            links=links,
            nodes=[
                SimpleNamespace(type="BSDF_PRINCIPLED", inputs=principled),
                SimpleNamespace(
                    type="OUTPUT_MATERIAL", inputs={"Volume": socket("volume")}
                ),
            ],
        ),
    )
    plain = SimpleNamespace(name="plain", use_nodes=False)
    assert principled_node(material).inputs is principled
    try:
        principled_node(plain)
    except SystemExit:
        pass
    else:
        raise AssertionError("an alpha that the script cannot read must be refused")
    normal_maps, volumes = detach_unread_inputs([material, plain])
    assert (normal_maps, volumes) == (["oak"], ["oak"])
    assert links == {"colour"}, "only the unread inputs lose their links"
    assert "oak" in report_notes(normal_maps, [])[0]
    assert report_notes([], []) == []
    print("self-test passed")


def main():
    if bpy is None:
        raise SystemExit("bake_cycles needs Blender's Python with bpy and numpy")
    args = parse_arguments()
    scene_path = os.path.abspath(args.scene)
    description_path = os.path.abspath(args.description)
    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)

    description = load_json(description_path)
    page = description["pages"][args.page]
    settings = effective_settings(
        description,
        {
            "samples": args.samples,
            "bounces": args.bounces,
            "diffuseBounces": args.diffuse_bounces,
            "glossyBounces": args.glossy_bounces,
            "seed": args.seed,
            "indirectClamp": args.clamp,
        },
    )
    unsupported = unsupported_inputs(description, page, settings)
    if unsupported:
        raise SystemExit(
            "this script cannot carry the description's " + ", ".join(unsupported)
        )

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
    uv_names = {select_uv_sets(obj, page.get("uvSet", 1)) for obj in objects}
    for name in page.get("noShadowCast", []):
        scene.objects[name].visible_shadow = False
    normal_maps, volumes = detach_unread_inputs(bpy.data.materials)

    materials = {}
    for obj in objects:
        for slot in obj.material_slots:
            if slot.material is not None:
                materials[slot.material.name] = slot.material

    size = args.page_size or page["width"]
    cycles_values = apply_cycles_settings(scene, cycles_settings(settings))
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
    alpha_seconds = 0.0
    if settings["premultiplyAlpha"]:
        alpha_image = bpy.data.images.new(
            "TandoorBakeAlpha", width=size, height=size, alpha=False, float_buffer=True
        )
        alpha_image.colorspace_settings.name = "Linear Rec.709"
        add_bake_image(materials.values(), alpha_image)
        alpha_seconds = bake_alpha(materials.values())
        combined_pixels *= pixels_of(alpha_image, size, size)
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
        "samples": settings["samples"],
        "bounces": settings["bounces"],
        "diffuseBounces": settings["diffuseBounces"],
        "glossyBounces": settings["glossyBounces"],
        "seed": settings["seed"],
        "premultiplyAlpha": settings["premultiplyAlpha"],
        "indirectClamp": settings["indirectClamp"],
        "indirectClampCycles": cycles_values["sample_clamp_indirect"],
        "cyclesSettings": cycles_values,
        "uvSets": sorted({light_map for light_map, _ in uv_names}),
        "textureUvSets": sorted({texture for _, texture in uv_names}),
        "normalMapsDetached": normal_maps,
        "volumesDetached": volumes,
        "targets": len(objects),
        "materials": len(materials),
        "lights": len(all_lights),
        "directLights": sorted(light.name for light in direct_lights),
        "passes": {
            "indirectSeconds": indirect_seconds,
            "directSeconds": direct_seconds,
            "alphaSeconds": alpha_seconds,
            "bakeSeconds": indirect_seconds + direct_seconds,
            "indirectMean": float(indirect_pixels[:, :, 0].mean()),
            "directMean": float(direct_pixels[:, :, 0].mean()),
            "combinedMean": float(combined_pixels[:, :, 0].mean()),
        },
        "outputs": {
            "linear": linear_path,
            "exr": exr_path,
        },
        "notes": report_notes(normal_maps, volumes),
    }
    report_path = args.report or os.path.join(out, "cycles.json")
    with open(report_path, "w", encoding="utf-8") as handle:
        json.dump(report, handle, indent="\t")
        handle.write("\n")
    print("CYCLES_REPORT " + json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    if "--self-test" in sys.argv[1:]:
        self_test()
    else:
        main()

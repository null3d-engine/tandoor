"""Builds the homepage demo room that the site's live page shows.

Run it with Blender 5.3 or newer, headless:

    blender --background --python scripts/scenes/home_room.py -- fixtures/home

It writes `home-room.glb`, `home-room.bake.json`, the textures the materials
use, and a short README. The room takes the package demo's shell and props from
`demo_room.py`, replaces the north wall with a large glazed opening of mullions,
and lights it from outside: a low sun and a sky panel beyond the opening are the
day's primary light, while a set of modest warm practicals carry the night.
Nothing here comes from a game project; every surface, material, texture, light
and the description are made by this script.
"""

import json
import math
import os
import sys

import bpy
import numpy as np
from mathutils import Vector

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

import demo_room as demo

PAGE_SIZE = 2048
# Without a limit, rare indirect paths that carry the sun's light show as specks
# at the sample count of these descriptions.
INDIRECT_CLAMP = 30.0
# The north wall's glazed opening, in metres from the room's centre line.
WINDOW_HALF_WIDTH = 1.8
WINDOW_SILL = 0.35
WINDOW_HEAD = 2.45
# The mullion grid: three vertical bars and one rail across the opening.
MULLION_X = (-1.2, 0.0, 1.2)
MULLION_Z = 1.4
# The site bakes this scene at a 960-texel page. Every chart is sized by its
# world area at one texel density, and a planar surface keeps its own aspect
# with square texels. The fill below is the share of the page the charts may
# claim; the pack places them in the rest.
SITE_PAGE = 960
CHART_FILL = 0.55
# The walls and ceiling carry the room's large soft gradients; they take a
# denser share of the chart than their area alone would give them.
SURFACE_BOOST = {
    name: 1.2
    for name in (
        "ceiling",
        "wall_east",
        "wall_west",
        "wall_south",
        "wall_north_left",
        "wall_north_right",
        "wall_north_above",
        "wall_north_below",
    )
}
# The day: a midday sun about 60 degrees above the horizon, shining through the
# glazing, with a clear sky panel beyond it. Directions are Blender travel
# directions: the light comes from the north glazing into the room and down.
DAY_SUN_DIRECTION = (0.25, -1.0, -1.78)
DAY_SUN_WATTS = 420.0
DAY_SUN_COLOR = (1.0, 0.97, 0.92)
DAY_SKY_COLOR = (0.50, 0.68, 1.0)
DAY_SKY_WATTS = 1500.0
# The night is a sunset: a low warm sun just above the horizon and a warm sky
# panel, with the interior lamps held well down so the sunset dominates.
SUNSET_SUN_DIRECTION = (0.25, -1.0, -0.09)
SUNSET_SUN_WATTS = 200.0
SUNSET_SUN_COLOR = (1.0, 0.36, 0.14)
SUNSET_SKY_COLOR = (1.0, 0.40, 0.30)
SUNSET_SKY_WATTS = 220.0
NIGHT_PRACTICAL_SCALE = 0.3
DAYLIGHT_NAMES = {"sun", "window_sky"}
SUNSET_NAMES = {"sunset_sun", "sunset_sky"}


def build_room(mats):
    """The demo room with a large glazed north opening and its mullions."""
    targets, blockers = demo.build_room(mats)
    for name in (
        "wall_north_left",
        "wall_north_right",
        "wall_north_below",
        "wall_north_above",
    ):
        for obj in list(targets):
            if obj.name == name:
                targets.remove(obj)
                bpy.data.objects.remove(obj, do_unlink=True)
    plaster = mats["plaster"]
    width = 3.0 - WINDOW_HALF_WIDTH
    side_x = (3.0 + WINDOW_HALF_WIDTH) / 2.0
    cuts = demo.ROOM_CUTS
    targets.append(
        demo.plane(
            "wall_north_left",
            (width, 2.8),
            (-side_x, 2.0, 1.4),
            (math.pi / 2.0, 0.0, 0.0),
            cuts,
            plaster,
        )
    )
    targets.append(
        demo.plane(
            "wall_north_right",
            (width, 2.8),
            (side_x, 2.0, 1.4),
            (math.pi / 2.0, 0.0, 0.0),
            cuts,
            plaster,
        )
    )
    targets.append(
        demo.plane(
            "wall_north_below",
            (2.0 * WINDOW_HALF_WIDTH, WINDOW_SILL),
            (0.0, 2.0, WINDOW_SILL / 2.0),
            (math.pi / 2.0, 0.0, 0.0),
            cuts,
            plaster,
        )
    )
    targets.append(
        demo.plane(
            "wall_north_above",
            (2.0 * WINDOW_HALF_WIDTH, 2.8 - WINDOW_HEAD),
            (0.0, 2.0, (2.8 + WINDOW_HEAD) / 2.0),
            (math.pi / 2.0, 0.0, 0.0),
            cuts,
            plaster,
        )
    )

    frame = mats["window_frame"]
    opening_height = WINDOW_HEAD - WINDOW_SILL
    opening_middle = (WINDOW_SILL + WINDOW_HEAD) / 2.0
    for index, x in enumerate(MULLION_X, 1):
        blockers.append(
            demo.box(
                f"window_bar_left_{index}",
                (0.05, 0.06, opening_height),
                (x, 2.0, opening_middle),
                4,
                frame,
            )
        )
    blockers.append(
        demo.box(
            "window_bar_rail",
            (2.0 * WINDOW_HALF_WIDTH, 0.06, 0.05),
            (0.0, 2.0, MULLION_Z),
            4,
            frame,
        )
    )
    return targets, blockers


def fair_atlas(targets):
    """Sizes every chart by its world area and repacks the shared atlas."""
    areas = [demo.uv_figures(obj) for obj in targets]
    density = CHART_FILL * SITE_PAGE**2 / sum(world for _, world in areas)
    for obj, (uv_area, world_area) in zip(targets, areas):
        boost = SURFACE_BOOST.get(obj.name, 1.0)
        factor = np.sqrt(world_area * density * boost**2 / (uv_area * SITE_PAGE**2))
        values = demo.light_uv_values(obj)
        corners = [obj.matrix_world @ Vector(corner) for corner in obj.bound_box]
        dims = sorted(
            max(corner[axis] for corner in corners)
            - min(corner[axis] for corner in corners)
            for axis in range(3)
        )
        planar = dims[0] <= 1e-4
        for island in demo.light_islands(obj, values):
            centre = island["lo"] + np.array([island["w"], island["h"]]) * 0.5
            values[island["loops"]] = (
                values[island["loops"]] - centre
            ) * factor + centre
            if not planar or island["w"] <= 0.0 or island["h"] <= 0.0:
                continue
            aspect = (
                dims[2] / dims[1]
                if island["w"] >= island["h"]
                else dims[1] / dims[2]
            )
            adjust = np.sqrt(aspect / (island["w"] / island["h"]))
            values[island["loops"]] = (
                values[island["loops"]] - centre
            ) * np.array([adjust, 1.0 / adjust]) + centre
        demo.set_light_uv_values(obj, values)
    demo.pack_charts(targets)


def build_practicals():
    """The interior lamps at real domestic powers, shared by both modes."""
    lights = []
    # Their direct light carries the night map, so each one casts its own pool
    # and shadow.
    lights.append(
        demo.add_light("key", "POINT", (1.2, 0.6, 2.4), 60.0, (1.0, 0.68, 0.38), radius=0.06)
    )
    lights.append(
        demo.add_light("fill", "POINT", (-1.2, -0.6, 2.4), 25.0, (0.62, 0.76, 1.0), radius=0.20)
    )
    lights.append(
        demo.add_light(
            "spot_north",
            "SPOT",
            (0.0, 1.8, 2.5),
            45.0,
            (1.0, 0.82, 0.60),
            radius=0.03,
            target=(0.5, 0.0, 0.75),
            cone=50.0,
            blend=0.5,
        )
    )
    lights.append(
        demo.add_light(
            "spot_east",
            "SPOT",
            (2.2, -1.4, 2.3),
            30.0,
            (0.80, 0.90, 1.0),
            radius=0.03,
            target=(0.5, 0.0, 0.75),
            cone=55.0,
            blend=0.45,
        )
    )
    lights.append(
        demo.add_light(
            "accent_spot",
            "SPOT",
            (-2.4, -1.7, 2.5),
            25.0,
            (1.0, 0.35, 0.75),
            radius=0.02,
            target=(-2.0, 1.8, 1.4),
            cone=30.0,
            blend=0.2,
        )
    )
    lights.append(
        demo.add_light(
            "range_lamp",
            "POINT",
            (-2.0, -1.3, 1.1),
            15.0,
            (1.0, 0.55, 0.20),
            radius=0.03,
            light_range=1.2,
        )
    )
    for index, (x, y, color) in enumerate(
        (
            (-2.6, 0.0, (1.0, 0.62, 0.32)),
            (2.6, 0.0, (0.45, 0.75, 1.0)),
            (0.0, -1.6, (0.60, 1.0, 0.55)),
            (0.0, 1.6, (0.85, 0.60, 1.0)),
        ),
        1,
    ):
        lights.append(
            demo.add_light(f"wash_{index}", "POINT", (x, y, 1.9), 20.0, color, radius=0.04)
        )
    lights.append(
        demo.add_area(
            "area_panel",
            (-1.5, 0.8, 2.65),
            (0.0, 0.0, 0.0),
            1.2,
            0.6,
            40.0,
            (0.75, 0.85, 1.0),
        )
    )
    # A bake-only spill spot: direct and indirect light, no shadow.
    lights.append(
        demo.add_light(
            "spill",
            "SPOT",
            (0.0, 0.0, 2.65),
            10.0,
            (1.0, 0.85, 0.65),
            radius=0.0,
            target=(0.5, 0.0, 0.0),
            cone=130.0,
            blend=0.9,
            shadow=False,
        )
    )
    return lights


def build_day_lights():
    """The midday sun and the clear sky panel beyond the glazing."""
    return [
        demo.add_sun("sun", DAY_SUN_DIRECTION, DAY_SUN_WATTS, DAY_SUN_COLOR),
        demo.add_area(
            "window_sky",
            (0.0, 2.3, 1.4),
            (-math.pi / 2.0, 0.0, 0.0),
            3.6,
            2.1,
            DAY_SKY_WATTS,
            DAY_SKY_COLOR,
        ),
    ]


def build_sunset_lights():
    """The low warm sun and the sunset sky panel beyond the glazing."""
    return [
        demo.add_sun("sunset_sun", SUNSET_SUN_DIRECTION, SUNSET_SUN_WATTS, SUNSET_SUN_COLOR),
        demo.add_area(
            "sunset_sky",
            (0.0, 2.3, 1.4),
            (-math.pi / 2.0, 0.0, 0.0),
            3.6,
            2.1,
            SUNSET_SKY_WATTS,
            SUNSET_SKY_COLOR,
        ),
    ]


def light_records(lights, practical_scale=1.0):
    """The description records, with the group and the practical weighting set."""
    records = [demo.light_record(obj) for obj in lights]
    for record in records:
        name = record["name"]
        record["group"] = (
            "spill"
            if name == "spill"
            else "daylight"
            if name in DAYLIGHT_NAMES
            else "sunset"
            if name in SUNSET_NAMES
            else "room"
        )
        if record["group"] == "room":
            record["watts"] = round(record["watts"] * practical_scale, 6)
    return records


def description(scene_file, size, targets, blockers, records, groups):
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
        "lights": records,
        "groups": [{"name": name, "mode": "direct-indirect"} for name in groups],
        "settings": {
            "samples": 256,
            "bounces": 10,
            "diffuseBounces": 8,
            "specularTransport": True,
            "glossyBounces": 8,
            "indirectClamp": INDIRECT_CLAMP,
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


def main():
    output = demo.parse_args()
    os.makedirs(output, exist_ok=True)
    demo.clear_scene()
    mats = demo.build_materials(
        os.path.join(output, demo.TEXTURE_DIR),
        sizes={"wood": 512, "wood_normal": 512},
        detail=True,
        compress=True,
    )
    mats["window_frame"] = demo.material("window_frame", (0.10, 0.08, 0.07), 0.6)
    targets, blockers = build_room(mats)
    demo.pack_atlas(targets)
    fair_atlas(targets)
    practicals = build_practicals()
    day_lights = build_day_lights()

    scene_file = "home-room.glb"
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

    # The sunset rig exists only in the night description, so the exported scene
    # keeps the day rig the still picture is rendered from.
    sunset_lights = build_sunset_lights()
    bpy.context.view_layer.update()
    target_names = sorted(obj.name for obj in targets)
    blocker_names = sorted(obj.name for obj in blockers)
    descriptions = (
        (
            "home-room.bake.json",
            light_records(practicals + day_lights),
            ["room", "spill", "daylight"],
        ),
        (
            "home-room-night.bake.json",
            light_records(practicals + sunset_lights, NIGHT_PRACTICAL_SCALE),
            ["room", "spill", "sunset"],
        ),
    )
    for name, records, groups in descriptions:
        document = description(
            scene_file, PAGE_SIZE, target_names, blocker_names, records, groups
        )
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
            "# Home room\n\n"
            "The homepage's live demo: the package demo's props in a room whose "
            "north wall opens to a large glazed window. The day description "
            "lights it with a midday sun and a clear sky through the glazing; "
            "the night description replaces them with a low sunset sun, a warm "
            "sky and dimmed practicals. It carries a second UV set for the "
            "light map and two bake descriptions beside it. No game asset is "
            "part of it.\n\n"
            f"- Geometry: {len(targets)} targets and {len(blockers)} blockers, {triangles} triangles.\n"
            f"- Window: {2.0 * WINDOW_HALF_WIDTH:.1f} m wide and "
            f"{WINDOW_HEAD - WINDOW_SILL:.2f} m tall, with mullions.\n"
            f"- Page: {PAGE_SIZE} texels a side.\n"
            f"- Indirect clamp: {INDIRECT_CLAMP:g}. It limits the bright specks that "
            "rare paths from the sun leave at 256 samples, and it makes the page "
            "slightly darker. The baker's own default is no clamp.\n\n"
            "Regenerate it with:\n\n"
            "```sh\n"
            "blender --background --python scripts/scenes/home_room.py -- fixtures/home\n"
            "```\n"
        )

    print(
        f"HOME_SCENE {json.dumps({'targets': len(targets), 'blockers': len(blockers), 'triangles': triangles, 'output': output})}"
    )


if __name__ == "__main__":
    main()

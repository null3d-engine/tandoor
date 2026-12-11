"""Writes the analytic encode fixture: one quad, one point light, one page.

The fixture is small enough to keep in the repository. It exists so a test can
bake a known light and check the pinned Null3D encoder returns the same light
after its sRGB bytes are decoded, against the analytic value and not a
reference image.

The quad lies in the glTF y-up frame at y = 0 and spans two metres on each
side. Its light-map coordinates cover the page exactly, so every texel carries
light. The coordinates turn the quad's far corner, along minus z, into the
page's top rows: the brightest texel is then near the light, in the top rows,
which pins the row order that the encoder reads.

Run it from the repository root:

    python3 scripts/analytic_fixture.py
"""

import json
import os
import struct

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUTPUT = os.path.join(ROOT, "fixtures", "analytic")

PAGE = 32
LIGHT = [0.8, 1.5, 0.8]
WATTS = 200.0

# Corners in the glTF y-up frame: x and z span one metre either side of the
# origin. The light-map coordinates map x to u and minus z to v, so v = 0 is the
# top of the page.
POSITIONS = [
    (-1.0, 0.0, -1.0),
    (1.0, 0.0, -1.0),
    (1.0, 0.0, 1.0),
    (-1.0, 0.0, 1.0),
]
NORMALS = [(0.0, 1.0, 0.0)] * 4
UVS = [(0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)]
# Counterclockwise seen from above, so the face points along plus y.
INDICES = [0, 3, 2, 0, 2, 1]

BUFFER_VIEWS = [
    ("POSITION", 34962),
    ("NORMAL", 34962),
    ("TEXCOORD_0", 34962),
    ("TEXCOORD_1", 34962),
    ("indices", 34963),
]


def main():
    os.makedirs(OUTPUT, exist_ok=True)

    data = bytearray()
    offsets = {}
    for name, value in [
        ("POSITION", POSITIONS),
        ("NORMAL", NORMALS),
        ("TEXCOORD_0", UVS),
        ("TEXCOORD_1", UVS),
    ]:
        offsets[name] = len(data)
        for vertex in value:
            data += struct.pack("<%df" % len(vertex), *vertex)
    offsets["indices"] = len(data)
    for index in INDICES:
        data += struct.pack("<H", index)

    with open(os.path.join(OUTPUT, "analytic.bin"), "wb") as binary:
        binary.write(data)

    sizes = {
        "POSITION": len(POSITIONS) * 3 * 4,
        "NORMAL": len(NORMALS) * 3 * 4,
        "TEXCOORD_0": len(UVS) * 2 * 4,
        "TEXCOORD_1": len(UVS) * 2 * 4,
        "indices": len(INDICES) * 2,
    }
    buffer_views = [
        {
            "buffer": 0,
            "byteOffset": offsets[name],
            "byteLength": sizes[name],
            "target": target,
        }
        for name, target in BUFFER_VIEWS
    ]

    accessors = [
        {
            "bufferView": 0,
            "componentType": 5126,
            "count": 4,
            "type": "VEC3",
            "min": [-1.0, 0.0, -1.0],
            "max": [1.0, 0.0, 1.0],
        },
        {
            "bufferView": 1,
            "componentType": 5126,
            "count": 4,
            "type": "VEC3",
        },
        {
            "bufferView": 2,
            "componentType": 5126,
            "count": 4,
            "type": "VEC2",
        },
        {
            "bufferView": 3,
            "componentType": 5126,
            "count": 4,
            "type": "VEC2",
        },
        {
            "bufferView": 4,
            "componentType": 5123,
            "count": len(INDICES),
            "type": "SCALAR",
        },
    ]

    gltf = {
        "asset": {"version": "2.0", "generator": "tandoor analytic fixture"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "floor", "mesh": 0}],
        "meshes": [
            {
                "name": "floor",
                "primitives": [
                    {
                        "attributes": {
                            "POSITION": 0,
                            "NORMAL": 1,
                            "TEXCOORD_0": 2,
                            "TEXCOORD_1": 3,
                        },
                        "indices": 4,
                        "material": 0,
                        "mode": 4,
                    }
                ],
            }
        ],
        "materials": [
            {
                "name": "white",
                "pbrMetallicRoughness": {
                    "baseColorFactor": [1.0, 1.0, 1.0, 1.0],
                    "metallicFactor": 0.0,
                    "roughnessFactor": 1.0,
                },
            }
        ],
        "buffers": [
            {"uri": "analytic.bin", "byteLength": len(data)},
        ],
        "bufferViews": buffer_views,
        "accessors": accessors,
    }

    with open(os.path.join(OUTPUT, "analytic.gltf"), "w") as text:
        json.dump(gltf, text, indent=2)
        text.write("\n")

    bake = {
        "schemaVersion": 0,
        "scene": {"file": "analytic.gltf", "unitScale": 1.0},
        "pages": [
            {
                "name": "analytic",
                "width": PAGE,
                "height": PAGE,
                "uvSet": 1,
                "targets": ["floor"],
                "blockers": [],
                "noShadowCast": [],
            }
        ],
        "lights": [
            {
                "name": "lamp",
                "kind": "point",
                "group": "bake",
                "color": [1.0, 1.0, 1.0],
                "watts": WATTS,
                "radius": 0.0,
                "castShadows": True,
                "position": LIGHT,
            }
        ],
        "groups": [{"name": "bake", "mode": "direct-indirect"}],
        "settings": {
            "samples": 4096,
            "bounces": 0,
            "diffuseBounces": 0,
            "glossyBounces": 0,
            "indirectClamp": 0.0,
            "seed": 1,
            "gain": 1.0,
            "denoise": False,
        },
    }

    with open(os.path.join(OUTPUT, "analytic.bake.json"), "w") as text:
        json.dump(bake, text, indent="\t")
        text.write("\n")


if __name__ == "__main__":
    main()

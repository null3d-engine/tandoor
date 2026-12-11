"""Builds the public texture-array fixtures.

Run it with Python 3:

    python3 scripts/scenes/texture_array.py fixtures/texture-array

The fixtures are two tiny glTFs that stress the baker's material texture
upload. Each declares 128 materials, so the uploader must place 128 base-colour
images and, in the second file, 128 metallic-roughness images. One image per
role is 4096 texels a side and the other 127 are one texel: without per-side
buckets an uploader that sizes every layer by the largest image would make two
8 GiB arrays and starve the trace.

The geometry is one quad. Nothing here comes from a game project; the files are
made by this script.
"""

import json
import os
import struct
import sys
import zlib

LAYERS = 128
SIDE = 4096


def chunk(kind, payload):
    body = kind + payload
    return (
        struct.pack(">I", len(payload))
        + body
        + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)
    )


def png(width, height, pixel):
    row = b"\x00" + bytes(pixel) * width
    raw = row * height
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )


def align(data, size=4):
    return data + b"\x00" * ((-len(data)) % size)


def build(folder, name, with_metallic):
    images = [png(SIDE, SIDE, (32, 32, 32, 255))]
    for layer in range(1, LAYERS):
        value = layer & 0xFF
        images.append(png(1, 1, (value, 255 - value, value, 255)))
    role_count = len(images)
    if with_metallic:
        images.append(png(SIDE, SIDE, (0, 255, 0, 255)))
        for layer in range(1, LAYERS):
            images.append(png(1, 1, (0, 255, layer & 0xFF, 255)))

    positions = struct.pack("<12f", 0, 0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0)
    normals = struct.pack("<12f", *([0, 0, 1] * 4))
    uvs = struct.pack("<8f", 0, 0, 1, 0, 1, 1, 0, 1)
    indices = struct.pack("<6H", 0, 1, 2, 0, 2, 3)

    blob = b""
    views = []

    def add_view(data, target=None):
        nonlocal blob
        offset = len(blob)
        blob += align(data)
        view = {"buffer": 0, "byteOffset": offset, "byteLength": len(data)}
        if target:
            view["target"] = target
        views.append(view)
        return len(views) - 1

    pos_view = add_view(positions, 34962)
    nrm_view = add_view(normals, 34962)
    uv_view = add_view(uvs, 34962)
    idx_view = add_view(indices, 34963)
    image_views = [add_view(image) for image in images]
    blob = align(blob, 4)

    materials = []
    for layer in range(LAYERS):
        material = {
            "name": f"layer-{layer}",
            "pbrMetallicRoughness": {
                "baseColorTexture": {"index": layer, "texCoord": 0},
                "metallicFactor": 0.0,
            },
        }
        if with_metallic:
            material["pbrMetallicRoughness"]["metallicRoughnessTexture"] = {
                "index": role_count + layer,
                "texCoord": 0,
            }
        materials.append(material)

    document = {
        "asset": {"version": "2.0", "generator": "tandoor texture array fixture"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "name": "quad"}],
        "meshes": [
            {
                "name": "quad",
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
                    }
                ],
            }
        ],
        "materials": materials,
        "textures": [{"source": index} for index in range(len(images))],
        "images": [
            {"bufferView": image_views[index], "mimeType": "image/png"}
            for index in range(len(images))
        ],
        "accessors": [
            {
                "bufferView": pos_view,
                "componentType": 5126,
                "count": 4,
                "type": "VEC3",
                "min": [0, 0, 0],
                "max": [1, 1, 0],
            },
            {"bufferView": nrm_view, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": uv_view, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": uv_view, "componentType": 5126, "count": 4, "type": "VEC2"},
            {
                "bufferView": idx_view,
                "componentType": 5123,
                "count": 6,
                "type": "SCALAR",
            },
        ],
        "bufferViews": views,
        "buffers": [{"byteLength": len(blob)}],
    }

    json_bytes = json.dumps(document, separators=(",", ":")).encode()
    json_bytes += b" " * ((-len(json_bytes)) % 4)
    bin_bytes = align(blob, 4)
    total = 12 + 8 + len(json_bytes) + 8 + len(bin_bytes)
    glb = (
        struct.pack("<III", 0x46546C67, 2, total)
        + struct.pack("<II", len(json_bytes), 0x4E4F534A)
        + json_bytes
        + struct.pack("<II", len(bin_bytes), 0x004E4942)
        + bin_bytes
    )
    glb_name = f"{name}.glb"
    with open(os.path.join(folder, glb_name), "wb") as handle:
        handle.write(glb)

    bake = {
        "schemaVersion": 0,
        "scene": {"file": glb_name, "unitScale": 1},
        "pages": [
            {
                "name": name,
                "width": 8,
                "height": 8,
                "uvSet": 1,
                "targets": ["quad"],
                "blockers": [],
            }
        ],
        "lights": [
            {
                "name": "key",
                "kind": "point",
                "position": [0.5, 0.5, 1.0],
                "watts": 100.0,
                "mode": "direct-indirect",
            }
        ],
        "settings": {"samples": 1, "bounces": 0, "diffuseBounces": 0, "glossyBounces": 0},
    }
    with open(os.path.join(folder, f"{name}.bake.json"), "w") as handle:
        json.dump(bake, handle, indent=1)
        handle.write("\n")
    gib = SIDE * SIDE * 4 * LAYERS / 1024**3
    print(
        f"{os.path.join(folder, glb_name)}: {len(glb)} bytes; "
        f"one layer per role at {SIDE} would be {gib:.2f} GiB"
    )


def main():
    folder = sys.argv[1]
    os.makedirs(folder, exist_ok=True)
    build(folder, "array", False)
    build(folder, "array16", True)


if __name__ == "__main__":
    main()

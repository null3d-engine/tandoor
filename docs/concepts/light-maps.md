---
id: concepts/light-maps
title: Light maps
summary: "What a light map holds, what tandoor writes, and the brightness rule that connects them."
---

# Light maps

A light map is an atlas of the light that falls on a scene's surfaces. A mesh
samples it at the page's texture coordinate set (`uvSet`, default 1). Null3D
reads the atlas, the direction and the metadata; the engine adds the light to a
material's diffuse term.

## What tandoor writes

- One 32-bit float linear OpenEXR of radiance per page.
- A direction EXR when the page asks for one; see [direction maps](direction-maps.md).
- A JSON manifest with the inputs, the settings, the timings and the counts.

The baker does not write a per-light-group EXR or a validity mask. An absent or
empty direction set writes no direction map.

tandoor does not write the `.null3d.baked-light` file. Null3D's
`assets lightmap encode` does that from the EXR and the glTF.

## Brightness

A Cycles `DIFFUSE` bake holds the light that leaves a white surface, which is the
irradiance divided by pi. The engine multiplies a light map by the surface's
diffuse colour and by `1 / pi`. A material that takes a Cycles bake sets
`lightMapIntensity` to pi.

tandoor writes the same value as Cycles: `E / pi`, unnormalised, with no albedo.
The encoder normalises the atlas and sets the file's `scale`; the material keeps
its intensity. Tandoor writes linear light and does not apply the sRGB display
transform. The Null3D fixture and `tools/lightmap-bake/bake.py` save through
Blender's display transform, so that fixture is sRGB-encoded; D-0015 records the
open contract decision.

## Rows and axes

The EXR's first row is the row a glTF mesh samples at `v = 0`, the image's top
row. The direction map follows the same row order. It holds a unit vector in
world space, pointing from the surface toward the aggregate light, in the glTF
y-up frame. The engine mirrors a below-surface vector and leans a near-parallel
one toward the normal; see [direction maps](direction-maps.md).

## Next

- [Bake description](../reference/bake-description.md)
- [Manifest](../reference/manifest.md)
- [Materials and alpha](materials.md)
- [Light groups and passes](light-groups.md)
- [Direction maps](direction-maps.md)
- [Command line](../cli.md)
- [D-0015: Tandoor writes linear E/pi](../decisions/0015-linear-radiance-contract.md)
- [D-0017: Direction contract](../decisions/0017-direction-contract.md)

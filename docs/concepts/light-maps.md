---
id: concepts/light-maps
title: Light maps
summary: "What a light map holds, what tandoor writes, and the brightness rule that connects them."
---

# Light maps

A light map is an atlas of the light that falls on a scene's surfaces. A mesh
samples it at its second texture coordinate set. Null3D reads the atlas, the
direction and the metadata; the engine adds the light to a material's diffuse
term.

## What tandoor writes

- A 32-bit float linear OpenEXR of radiance for each light group.
- A direction EXR, when the page asks for one.
- A validity mask.
- A JSON manifest with the inputs, the settings, the timings and the counts.

tandoor does not write the `.null3d.baked-light` file. Null3D's
`assets lightmap encode` does that from the EXR and the glTF.

## Brightness

A Cycles `DIFFUSE` bake holds the light that leaves a white surface, which is the
irradiance divided by pi. The engine multiplies a light map by the surface's
diffuse colour and by `1 / pi`. A material that takes a Cycles bake sets
`lightMapIntensity` to pi.

tandoor writes the same value as Cycles: `E / pi`, unnormalised, with no albedo.
The encoder normalises the atlas and sets the file's `scale`; the material keeps
its intensity.

## Rows and axes

The EXR's first row is the row a glTF mesh samples at `v = 0`, the image's top
row. The direction is a unit vector in world space, pointing from the surface
toward the light, in the glTF y-up frame. Its payload is three signed bytes times
127.

## Next

- [Bake description](../reference/bake-description.md)
- [Command line](../cli.md)

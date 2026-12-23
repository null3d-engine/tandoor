---
id: concepts/light-maps
title: Light maps
summary: "What a light map holds, what tandoor writes, and the brightness rule that connects them."
---

# Light maps

A light map is an atlas of the light that falls on a scene's surfaces. A mesh
samples it at the page's texture coordinate set (`uvSet`, default 1). A consumer
reads the atlas, the direction and the metadata; it adds the light to a
material's diffuse term.

## What tandoor writes

- One 32-bit float linear OpenEXR of radiance per page.
- A direction EXR when the page asks for one; see [direction maps](direction-maps.md).
- A JSON manifest with the inputs, the settings, the timings and the counts.
- An opt-in chart mask and raster record when `--mask` or `--raster-record` is
  given, for parity and diagnostics; see the [command line](../cli.md).

The baker does not write a per-light-group EXR. The chart mask is a diagnostic,
not part of the consumer's light-map file. An absent or empty direction set
writes no direction map.

tandoor does not write a consumer's encoded light-map file. A consumer's encoder
builds that file from the EXR and the glTF.

## What the format carries

A texel holds diffuse radiance and one direction. It cannot hold a
view-dependent specular response or a set of directions. A consumer may carry
specular in a separate payload or compute it live, by its own choice. This is a
property of the light-map format, not a gap in the baker. The [fidelity
limits](fidelity-limits.md) page states it in full.

The default bake carries one specular reflection at each hit and no specular
continuation, the caustics-on component that a diffuse-indirect reference map
holds. `settings.specularTransport` false traces diffuse transport only, as a
caustics-off diagnostic; true with an explicit `glossyBounces` depth above zero
bakes the full look. A full-look map measures more than a diffuse-indirect
reference, so the two are not compared as parity.

## Brightness

The consumer's formula is:

    L_out = diffuse colour × (1 / pi) × map × scale × lightMapIntensity

A Blender `DIFFUSE` bake holds the light that leaves a white surface, which is the
irradiance divided by pi. A map that holds `E / pi` takes `lightMapIntensity =
pi` times any look factor. `scale` is the encoder's atlas scale, and the loader
applies it.

tandoor writes `E / pi`, unnormalised, with no albedo. A consumer's encoder may
normalise the atlas and record that scale; the material then keeps its intensity.
Tandoor writes linear light and does not apply the sRGB display transform. A
reference image saved through Blender's image save is display-encoded, not
linear, unless the save is explicitly linear; D-0015 records the contract.

## Rows and axes

The EXR's first row is the row a glTF mesh samples at `v = 0`, the image's top
row. The direction map follows the same row order. It holds a unit vector in
world space, pointing from the surface toward the aggregate light, in the glTF
y-up frame. The consumer mirrors a below-surface vector and leans a near-parallel
one toward the normal; see [direction maps](direction-maps.md).

## Next

- [Light-map baking features](features.md)
- [Bake description](../reference/bake-description.md)
- [Manifest](../reference/manifest.md)
- [Materials and alpha](materials.md)
- [Light groups and passes](light-groups.md)
- [Direction maps](direction-maps.md)
- [Fidelity limits](fidelity-limits.md)
- [Command line](../cli.md)
- [D-0015: Tandoor writes linear E/pi](../decisions/0015-linear-radiance-contract.md)
- [D-0017: Direction contract](../decisions/0017-direction-contract.md)

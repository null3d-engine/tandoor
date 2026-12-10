---
id: concepts/materials
title: Materials and alpha
summary: "How the bake samples a material's textures and how it transports opaque, masked and blended surfaces."
---

# Materials and alpha

A material gives a surface its colour and its coverage. The bake reads two of a
material's textures, treats alpha as coverage, and leaves normal maps and
emission to the engine.

## Textures

A material colours its surface from two glTF images:

- The base-colour image is decoded from sRGB to linear light before it is
  sampled. Its alpha channel is coverage, not colour.
- The metallic-roughness image is linear. The bake reads roughness from the
  green channel and metalness from the blue channel, as glTF packs them.

Material images read texture coordinate set 0. A `KHR_texture_transform` may
offset, rotate or scale the coordinates, or override the set; the bake honours
the transform. A texture that reads the page's light-map set is refused, because
the light map and the material cannot share one set of coordinates.

The glTF sampler wrap modes apply: repeat, mirrored repeat and clamp to edge.
The sampler reads mip level 0 with bilinear filtering. A bake shades a light-map
texel centre and has no ray differentials to choose a mip, so a mip would blur
the albedo by the light-map density instead of the surface.

Only the base-colour and metallic-roughness images are read. Normal maps,
occlusion maps and emission textures do not change the baked light. The bake
does not add an emissive material's own light; a light source is a light in the
bake description.

Every image is converted to eight-bit RGBA before sampling. A 16-bit or
floating-point source is quantized to eight bits, so fine gradients lose
precision. The bake has no higher-precision texture path today.

## Alpha

A material's alpha is its base-colour factor alpha times its image alpha, then
reduced by its glTF alpha mode:

- `OPAQUE` ignores alpha; the surface is fully present.
- `MASK` compares alpha with `alphaCutoff` (default 0.5). The surface is present
  where alpha reaches the cutoff and absent below it.
- `BLEND` keeps alpha as a coverage weight.

The transport uses that weight in three places:

- The primary diffuse light is multiplied by the surface alpha, so a translucent
  surface reflects the light in proportion to its coverage.
- An indirect ray takes the surface with probability alpha and passes through
  with probability one minus alpha. No inverse weight is applied, so the mean is
  alpha times the surface contribution plus one minus alpha times the
  pass-through contribution. The estimator is unbiased.
- A shadow ray marches through transparent hits. At each transparent hit it
  multiplies the transmission by one minus alpha and continues; it stops at the
  first opaque hit. The march crosses at most 16 transparent surfaces; the 17th
  transparent hit is treated as blocked, which bounds the loop on a deep stack.
- An indirect ray bounds pass-through crossings, not surface hits. All surfaces
  up to and including the 17th keep their probabilities, and the surface branch
  at the 17th is still shaded if chosen. Only the pass-through branch stops, so
  the light beyond the 17th crossing is dropped. A stack deeper than that is
  truncated, so it is an approximation; a stack within the bound is exact in the
  mean.

The blend branch matches a consumer's `DIFFUSE` pass, which stores alpha times
the opaque result. A consumer that compares against such a pass compares the
same quantity.

## Comparing a bake

A consumer's post-process may zero-fill texels below its near-black line. That
step changes both sides of a comparison. Run both sides through the same
post-process, or exclude the affected texels; the parity harness accepts an
exclusion mask for this. Do not compare a zero-filled result with a linear one.
The mask must be consumer-owned and fixed before the comparison; the harness
caps the excluded share. A mask chosen after seeing the result is not valid
evidence.

A consumer may also apply a runtime radiance floor after decoding and before
intensity. A parity comparison must apply the same floor to both sides, or
exclude the below-floor texels with a registered exclusion mask. It must never
compare a floored texel as if it were lit. The harness reports both below-floor
shares before flooring, so the gate sees what the floor hid.

## Next

- [Light maps](light-maps.md)
- [Manifest](../reference/manifest.md)
- [D-0016: Alpha transport and texture limits](../decisions/0016-alpha-transport.md)

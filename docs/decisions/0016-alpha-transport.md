# D-0016: Alpha transport and texture limits

- Date: 2026-12-10
- Status: accepted

## Decision

The bake transports alpha as a coverage weight:

- `OPAQUE` surfaces are fully present.
- `MASK` surfaces are present where alpha reaches `alphaCutoff` (default 0.5).
- `BLEND` surfaces carry alpha as their weight.

The primary diffuse light is multiplied by alpha. An indirect ray takes the
surface with probability alpha and passes through otherwise, with no inverse
weight. A shadow ray crosses at most 16 transparent surfaces, multiplying the
transmission by one minus alpha at each, and stops at the first opaque hit; the
17th transparent hit is treated as blocked. An indirect ray bounds pass-through
crossings, not surface hits: all surfaces up to and including the 17th keep
their probabilities, the 17th surface is still shaded if chosen, and only the
pass beyond the 17th crossing is dropped.

Material textures are eight-bit RGBA. They read texture coordinate set 0 at mip
level 0 with bilinear filtering, the glTF wrap modes and
`KHR_texture_transform`. Base colour is decoded from sRGB; metallic-roughness is
linear. Only the base-colour and metallic-roughness images affect the bake.

## Reason

The branch estimator is unbiased: its mean is alpha times the surface
contribution plus one minus alpha times the pass-through contribution. It
matches a consumer's `DIFFUSE` pass, which stores alpha times the opaque result.
The shadow march composes transmission through a stack of transparent surfaces.
The cap bounds the loop on a deep stack, where the remaining transmission is
small.

A bake has no ray differentials, so a mip would blur the albedo by the light-map
density rather than the surface. Eight bits match the glTF images the consumer
reads; a higher-precision source gains no precision after the consumer's
eight-bit map.

## Consequence

A stack deeper than the pass-through bound is truncated: the estimator keeps the
probabilities of every surface up to and including the 17th, and drops only the
light beyond the 17th crossing, so the estimator is unbiased for the truncated
path. The shadow march is conservative and blocks the 17th transparent hit. A
16-bit or floating-point source is quantized to eight bits, so fine gradients
lose precision. Emission textures and normal maps are not read, and the bake
does not add an emissive material's own light.

A consumer whose post-process zero-fills near-black texels must run both sides
through that post-process or exclude those texels. The parity harness accepts an
exclusion mask for this. The mask must be consumer-owned and fixed before the
comparison, and the harness caps the excluded share. A mask chosen after seeing
the result is not valid evidence.

A consumer may apply a runtime radiance floor after decoding and before
intensity. A comparison must apply the same floor to both sides, or exclude the
below-floor texels with a registered mask. It must never compare a floored texel
as if it were lit. The harness reports both below-floor shares before flooring,
so the gate sees what the floor hid.

## Amendment (2026-12-10)

This amendment does not change the accepted decision. It records two later
clarifications, and it replaces the original rationale's product-specific term
for the consumer with neutral wording; the accepted decision is unchanged.

The eight-bit store is a cost trade-off, not a match to a consumer's images. A
consumer's image precision is its own choice. The bake quantizes every source to
eight bits today, so a higher-precision source gains no precision after that
store.

The bake does not yet read emission as a light source or normal maps. The
emissive image is not loaded; the emissive factor is read and uploaded but not
traced. Sun angular size, emitter radius in the direction pass, and glossy or
glass bounce transport are also not implemented. These are planned work, not
permanent limits. The cost bounds, their behaviour today and the detection
methods are in [fidelity limits](../concepts/fidelity-limits.md).

## Amendment (2026-12-28)

[D-0024](0024-target-alpha.md) replaces the sentence that the primary diffuse
light is multiplied by alpha, and the reason that a `DIFFUSE` pass stores alpha
times the opaque result. A texel now stores the light that arrives at the target,
without the target's own alpha, unless `settings.premultiplyAlpha` is true. The
rules for indirect rays, shadow rays and textures are unchanged.

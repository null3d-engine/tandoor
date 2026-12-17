---
id: concepts/materials
title: Materials and alpha
summary: "How the bake samples a material's textures and how it transports opaque, masked and blended surfaces."
---

# Materials and alpha

A material gives a surface its colour and its coverage. The bake reads two of a
material's textures and treats alpha as coverage.

## Textures

A material colours its surface from two glTF images:

- The base-colour image is stored in sRGB. Bilinear filtering blends the four
  taps in their sRGB encoding, and the blended colour is decoded to linear
  light. Its alpha channel is coverage, not colour.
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

The bake reads the base-colour and metallic-roughness images. Every image is
converted to eight-bit RGBA before sampling; a 16-bit or floating-point source
is quantized at that step. The bake has no higher-precision texture path today.
The [fidelity limits](fidelity-limits.md#eight-bit-texture-store) page gives the
cause, the failure mode and how to detect it.

## Specular and IOR

The bake reads `KHR_materials_specular.specularFactor` and
`KHR_materials_ior.ior`. The specular factor is neutral at 1.0. The IOR
defaults to 1.5 and scales the share through the
Fresnel F0 ratio to IOR 1.5. The diffuse weight follows a table computed at that
neutral level from the specular lobe's exact-Fresnel, height-correlated
masking-shadowing and multiple-scatter reflectance. The table is indexed by the
bounce surface's roughness and its outgoing view cosine, the cosine between the
surface normal and the direction toward the previous path vertex, in 0.05 steps
and bilinear between them.

The tabled quantity is the diffuse retention at that view: one minus the lobe's
directional reflectance, so the diffuse and specular shares together return the
incoming light. The reflectance grows toward grazing, more so on smooth
surfaces; a single roughness-only share would leave the smooth and grazing
bounces over-provided.

The specular factor scales the share: 1.0 keeps the tabled share, 0 leaves
the whole diffuse lobe, and a factor above the neutral enlarges the share. The
factor scales the normal-incidence Fresnel F0 while the grazing limit F90 stays
one, matching Cycles Principled, and a factor of zero reflects nothing at any
angle. The diffuse weight takes the remainder. When
`specularTransport` is off there is no specular share to remove, so a bounce
surface keeps the full diffuse albedo and the attenuation is not applied. At an
indirect hit, a dielectric reflects its diffuse colour times that remaining
weight and a directional GGX specular lobe. The lobe keeps its Fresnel rise
toward grazing; it is sampled into the path and its reflection continues to the
next surface, so specular interreflection is traced. The continuation depth is
`glossyBounces` in the bake description; the map's specular content saturates
by depth two, and the default depth has headroom. A metal reflects its base
colour on the single
scatter and its base colour squared on the multiple scatter, because the
multiple lobe reflects at least twice. A rough coloured metal is therefore
darker than its base, and the two terms restore the white lobe's unit energy.

The stored map carries the incident light divided by pi. A texel whose primary
surface is a full metal stores zero, because the diffuse closure does not
exist there; a partial metal stores the same incident light as a dielectric,
and the consumer applies its diffuse colour and metalness at run time. glTF's
`metallicFactor` defaults to one, so a material that omits it is a full metal.
A bake warns for each target whose material is a full metal with no
metallic-roughness image, so an empty map has a stated cause.

The bake does not read `specularColorFactor` or the specular texture. A coloured
or textured specular reflection is a known limitation of the model.

## Alpha

A material's alpha is its base-colour factor alpha times its image alpha, then
reduced by its glTF alpha mode:

- `OPAQUE` ignores alpha; the surface is fully present.
- `MASK` compares alpha with `alphaCutoff` (default 0.5). The surface is present
  where alpha reaches the cutoff and absent below it.
- `BLEND` keeps alpha as a coverage weight.

The transport uses that weight as follows:

- The primary diffuse light is multiplied by the surface alpha, so a translucent
  surface reflects the light in proportion to its coverage.
- An indirect ray takes the surface with probability alpha and passes through
  with probability one minus alpha. No inverse weight is applied, so the mean is
  alpha times the surface contribution plus one minus alpha times the
  pass-through contribution. The estimator is unbiased.
- A shadow ray marches through transparent hits. At each transparent hit it
  multiplies the transmission by one minus alpha and continues; it stops at the
  first opaque hit. The march crosses at most 16 transparent surfaces; the 17th
  counts as blocked. The [fidelity
  limits](fidelity-limits.md#sixteen-transparent-crossings-on-a-shadow-ray) page
  gives the cause, the failure mode and how to detect it.
- An indirect ray bounds pass-through crossings, not surface hits. All surfaces
  up to and including the 17th keep their probabilities, and the surface branch
  at the 17th is still shaded if chosen. Only the pass-through branch stops. The
  [fidelity limits](fidelity-limits.md#sixteen-transparent-crossings-on-a-shadow-ray)
  page gives the failure mode and how to detect it.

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
- [Fidelity limits](fidelity-limits.md)
- [Manifest](../reference/manifest.md)
- [D-0016: Alpha transport and texture limits](../decisions/0016-alpha-transport.md)

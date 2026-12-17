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

- The base-colour image is stored in sRGB. Filtering blends stored bytes in
  their sRGB encoding, and the blended colour is decoded to linear light once.
  Its alpha channel is coverage, not colour.
- The metallic-roughness image is linear. The bake reads roughness from the
  green channel and metalness from the blue channel, as glTF packs them.

Material images read texture coordinate set 0. A `KHR_texture_transform` may
offset, rotate or scale the coordinates, or override the set; the bake honours
the transform. A texture that reads the page's light-map set is refused, because
the light map and the material cannot share one set of coordinates.

The glTF sampler wrap modes apply: repeat, mirrored repeat and clamp to edge.
The wrap acts on every filter tap, so a tap across a repeat or mirror seam reads
the edge on the other side.

### Filter modes

Each page in the bake description carries a `filter` field that names the
default texture filtering mode. Its default is `level0_encoded_bilinear`, which
is the reference-matching mode: it reads level zero with bilinear filtering in
the stored encoding, so a reference bake stays deterministic and byte-identical
to the Cycles non-tiled image path. A glTF sampler whose magnification or
minification filter is nearest overrides its slot to nearest; a linear sampler
leaves the page default alone.

The modes are:

- `level0_encoded_bilinear` - level-zero bilinear in stored bytes. Base colour
  blends its encoded taps before decoding once. No mip chain is allocated.
- `trilinear` - an encoded-space mip chain sampled trilingually. The UV
  derivative's longer axis selects the level, so one filtered sample does not
  alias along a stretched coordinate.
- `anisotropic` - trilingually filtered at the shorter-axis level with up to
  sixteen taps along the major UV axis and the hard sixteen-to-one anisotropy
  ratio clamp from the Cycles tiled-image rule.
- `nearest` - level-zero point sampling.

Mip chains are built from the stored bytes, not from decoded linear light. Each
level is the two-by-two box average of the previous level with odd dimensions
repeating the edge texel, and the sum rounds half up to eight bits. Base colour
mips therefore average sRGB bytes and decode the blended result once. The chain
runs from the full image to one texel.

Mip levels are selected from UV derivatives. At the primary surface the
derivative comes from one page texel's footprint mapped through the triangle's
light-map and material UV sets, including UV transforms. Every secondary ray
carries a compact footprint and direction spread: the footprint transfers
through the ray length, the hit triangle's tangent frame turns it into UV
derivatives, and a rough bounce widens the direction spread from the closure
roughness. Shadow rays carry zero derivatives and read level zero. A bucket
rounds its side up to a power of two when it holds a mip chain, and the manifest
records the page filter and the largest allocated mip level.

The bake reads the base-colour and metallic-roughness images. Every image is
converted to eight-bit RGBA before sampling; a 16-bit or floating-point source
is quantized at that step. The bake has no higher-precision texture path today.
The [fidelity limits](fidelity-limits.md#eight-bit-texture-store) page gives the
cause, the failure mode and how to detect it.

## Specular and IOR

The bake evaluates the Cycles 5.3.0 Principled BSDF closure at every bounce
surface. It reads the base colour, the metallic factor, the roughness,
`KHR_materials_specular.specularFactor` and `KHR_materials_ior.ior` (default
1.5).

Roughness sets the GGX microfacet width `alpha = roughness^2`. The dielectric
and metal lobes use the GGX normal distribution and the height-correlated
Smith masking-shadowing term.

The glTF specular factor maps to Blender's Specular IOR Level as
`0.5 * specularFactor`. The neutral level 0.5 leaves the IOR's F0 unchanged. A
different level scales F0 by twice the level and derives the effective IOR from
the scaled F0; the grazing limit F90 stays one. The dielectric lobe evaluates
the exact unpolarised Fresnel equations at the effective IOR and remaps the
curve between its real F0 and F90 through Generalized Schlick. A factor of zero
gives an effective IOR of one, so the dielectric lobe is absent and the diffuse
layer keeps its full weight.

Cycles layers the closures in a fixed order:

- **Metal.** When metalness is non-zero, a GGX lobe with weight equal to the
  metalness uses the F82-Tint conductor Fresnel. With the default white
  specular tint this reduces to Schlick's polynomial, with F0 set to the base
  colour clamped to one. The remaining weight becomes one minus the metalness.
- **Dielectric specular.** The GGX dielectric lobe takes the remaining weight.
  Its layer albedo is the darkened lobe weight times the Cycles
  Generalized-Schlick GGX directional interpolation table at the view cosine,
  the cosine between the surface normal and the direction toward the previous
  path vertex. The layer attenuates the weight under it.
- **Diffuse.** The Lambertian diffuse layer takes the remaining weight after
  the dielectric layer albedo, times the base colour.

Energy compensation follows Cycles. The GGX directional reflectance E and its
cosine-weighted average E_avg come from the Cycles precomputed tables at the
bounce surface's roughness and view cosine. Each microfacet lobe is scaled by
1 / E. The average Fresnel Fss, from the dielectric Fresnel fit or the
conductor F82 average, gives the multiple-scatter average
`Fms = Fss * E_avg / (1 - Fss * (1 - E_avg))`. The lobe's closure weight is
darkened by `(1 + Fms * (1 - E) / E) / (1 / E)`. The Fresnel term keeps its
angle profile. The closure reads the Cycles GGX tables directly; no fitted luma
table or scalar split enters it.

At an indirect hit, the next-event light evaluates the diffuse closure and the
active specular closures. The path chooses a closure in proportion to the
Cycles sample weights. A diffuse continuation samples a cosine hemisphere; a
specular continuation samples the half-vector and cosine mixture and evaluates
the exact microfacet lobes. Specular interreflection is therefore traced. The
continuation depth is `glossyBounces` in the bake description; the map's
specular content saturates by depth two, and the default depth has headroom.

When `specularTransport` is off, the specular closures are absent and no layer
attenuation is applied. A bounce surface then keeps its diffuse albedo times one
minus the metalness.

The stored map carries the incident light divided by pi. A texel whose primary
surface is a full metal stores zero, because the diffuse closure does not
exist there; a partial metal stores the same incident light as a dielectric,
and the consumer applies its diffuse colour and metalness at run time. glTF's
`metallicFactor` defaults to one, so a material that omits it is a full metal.
A bake warns for each target whose material is a full metal with no
metallic-roughness image, so an empty map has a stated cause.

The model reads the scalar specular factor and IOR inputs. It does not read
`specularColorFactor` or a specular texture, and it does not implement coat or
sheen layers. The reference scene's materials use none of these inputs, so
those closures are outside this model.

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

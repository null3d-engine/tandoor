---
id: concepts/materials
title: Materials and alpha
summary: "How the bake samples a material's textures, evaluates the Cycles Principled closure stack and transports opaque, masked and blended surfaces."
---

# Materials and alpha

A material gives a surface its colour, its closure stack and its coverage. The
bake evaluates the Cycles 5.3.0 Principled BSDF closure at every bounce surface.
The closure, its tables and the layer order match the Cycles kernel in
`kernel/svm/closure.h` and `kernel/closure/bsdf_*.h`.

## Textures

The bake reads every sampled map that the Principled inputs use:

- The base-colour image is stored in sRGB. Filtering blends stored bytes in
  their sRGB encoding, and the blended colour is decoded to linear light once.
  Its alpha channel is coverage, not colour.
- The metallic-roughness image is linear. The bake reads roughness from the
  green channel and metalness from the blue channel, as glTF packs them.
- Extension colour maps (`specularColorTexture`, `sheenColorTexture` and
  `emissiveTexture`) use the base-colour rule: sRGB taps, one decode after
  blending, and a linear alpha channel.
- Extension data maps (`specularTexture` alpha, `transmissionTexture` red,
  `coatTexture` red, `coatRoughnessTexture` green, `sheenRoughnessTexture`
  alpha) are linear and multiply their scalar factor.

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

Every image is converted to eight-bit RGBA before sampling; a 16-bit or
floating-point source is quantized at that step. The bake has no
higher-precision texture path today. The [fidelity
limits](fidelity-limits.md#eight-bit-texture-store) page gives the cause, the
failure mode and how to detect it.

## Closure stack

Cycles builds the Principled closure from the following layers, in order. Each
layer's weight attenuates the layers under it. The layer weights and the
selection probabilities are the Cycles sample weights.

1. **Transparent.** Alpha below one adds a transparent closure with weight
   `1 - alpha` and scales the surface weight by alpha.
2. **Sheen.** The sheen tint and weight form a Linearly Transformed Cosines
   lobe. Its albedo attenuates the layers below it. A non-zero coat weight also
   tilts the sheen normal toward the coat normal.
3. **Coat.** The coat is a dielectric GGX lobe on the coat normal.
   Its Beer-Lambert tint at the view angle attenuates the layers below it.
   `coat_ior` sets the film IOR, and the clearcoat roughness sets its GGX width.
4. **Emission.** The emission colour times emission strength is multiplied by
   alpha, sheen attenuation and coat attenuation. It is added at an indirect
   hit, not at the primary surface.
5. **Metal.** When metalness is non-zero, a GGX lobe with weight equal to the
   metalness uses the F82-Tint conductor Fresnel. The base colour clamped to one
   is F0, and `specular_tint` is the F82 target. A thin film replaces that curve
   with the Airy summation over the metal. The remaining weight becomes one
   minus the metalness.
6. **Transmission.** A thin-wall surface uses front and back Fresnel with the
   slab Beer-Lambert tint and the internal-reflection series. Its reflection is
   a dielectric GGX lobe with the specular-tint F0; its transmitted lobe is a
   rough thin-glass closure. A smooth thin glass passes through as a transparent
   closure with its transmittance. A closed surface uses a GGX glass lobe with
   reflection and refraction. On a back face the IOR inverts and the thin-film
   IOR is taken local to the glass. Dispersion follows Cycles 5.3 RGB
   dispersion: the host shader flag asks the path for one wavelength from the
   D65 luminance fit, the closed glass evaluates the Cauchy curve at that
   wavelength, and the first dispersive hit multiplies the path throughput by
   `wavelength_to_rgb_d65(wavelength) / probability`. The path reuses that
   wavelength across later bounces. This is exact Cycles 5.3 behavior, including
   its `#ifdef __SPECTRAL__` RGB implementation.
7. **Dielectric specular.** The GGX dielectric lobe takes the remaining weight
   and applies the specular-tint colour to its F0, clamped to one. Its layer
   albedo attenuates the layers below it. A thin-film stack replaces the F0 curve
   with the Airy summation over the film thickness and IOR. A tint can put the F0
   above that of the index. Cycles then lets a filmed surface and a thin wall
   reflect more than all the light and pass a negative rest; tandoor clamps the
   reflectance to one.
8. **Subsurface.** A thin wall splits the layer into diffuse reflection and
   translucent transmission around the normal. A closed surface uses the
   BSSRDF setup: each channel below the minimum radius stays a diffuse layer,
   and the remaining channels carry the random-walk, Burley, legacy or skin
   radius adjustment and sample weight. The baker transports the closed
   closure through the same mesh locally. Random-walk methods refract through
   the entry interface with the Cycles GGX visible-normal draw (or sample a
   diffuse entry for skin), compute the Cycles homogeneous scattering albedo
   and extinction with the Van de Hulst or scalar remap, sample exponential
   free flights and Henyey-Greenstein or Dwivedi guided phase directions with
   the similarity switch, and exit at the mesh boundary for a white diffuse
   response. The Burley method uses the Cycles Christensen-Burley disk profile,
   radius root solve and multi-hit MIS resampling. All configured methods are
   implemented without a local-diffuse approximation.
9. **Diffuse.** The remaining weight times the base colour is Lambertian when
   diffuse roughness is almost zero. A larger diffuse roughness uses the
   improved Oren-Nayar model with its multiple-scatter energy compensation.

Roughness sets the GGX microfacet width `alpha = roughness^2`. Anisotropy
divides and multiplies the two axes by the aspect from the anisotropic amount
and rotates the tangent by the stored turns. The dielectric and metal lobes use
the GGX normal distribution and the height-correlated Smith
masking-shadowing term.

The glTF specular factor maps to Blender's Specular IOR Level as
`0.5 * specularFactor`. The neutral level 0.5 leaves the IOR's F0 unchanged. A
different level scales F0 by twice the level and derives the effective IOR from
the scaled F0; the grazing limit F90 stays one. The dielectric lobe evaluates
the exact unpolarised Fresnel equations at the effective IOR and remaps the
curve between its real F0 and F90 through Generalized Schlick. A factor of zero
gives an effective IOR of one, so the dielectric lobe is absent and the diffuse
layer keeps its full weight.

Energy compensation follows Cycles. The GGX directional reflectance E and its
cosine-weighted average E_avg come from the Cycles precomputed tables at the
bounce surface's roughness and view cosine. Each microfacet lobe is scaled by
1 / E. The average Fresnel Fss, from the dielectric Fresnel fit or the
conductor F82 average, gives the multiple-scatter average
`Fms = Fss * E_avg / (1 - Fss * (1 - E_avg))`. The lobe's closure weight is
darkened by `(1 + Fms * (1 - E) / E) / (1 / E)`. The Fresnel term keeps its
angle profile. Closed glass reads the Cycles closed-glass directional and
average tables, including the backface inverse tables. The closure reads the
Cycles tables directly; no fitted luma table or scalar split enters it.

At an indirect hit, the next-event light evaluates every active lobe with its
own normal, then the path selects one layer by its Cycles sample weight. A
diffuse or translucent continuation samples a cosine hemisphere; a sheen
continuation samples the LTC distribution; a microfacet continuation samples the
visible GGX normal for reflection or refraction; a thin transmission mirrors
the incident direction before sampling. Closed glass traces the refracted ray
on a back face with the inverted IOR. The continuation depth is
`glossyBounces` in the bake description.

When `specularTransport` is off, sheen, coat, metal, transmission and
dielectric layers add no lobes, and sheen, coat and dielectric apply no layer
attenuation. Metalness and transmission weight still remove their shares from
the remaining weight, and subsurface still runs; a bounce surface then keeps
its diffuse albedo times one minus the metalness, one minus the transmission
weight and one minus the subsurface weight.

## glTF extensions and overrides

The scene loader maps these glTF material extensions to the Principled inputs:
`KHR_materials_specular`, `KHR_materials_ior`, `KHR_materials_clearcoat`,
`KHR_materials_sheen`, `KHR_materials_transmission`,
`KHR_materials_dispersion`, `KHR_materials_anisotropy`,
`KHR_materials_iridescence` and `KHR_materials_emissive_strength`. Their
factors and texture slots follow the Blender 5.3 glTF importer mapping.

Inputs that glTF cannot carry (subsurface, diffuse roughness, explicit coat IOR
and tint, thin-film parameters and shading normal overrides) travel in the
description's optional `materials` map, keyed by glTF material name. The
[reference](../reference/bake-description.md#materials) page lists the fields.

The stored map carries the incident light divided by pi. A texel whose primary
surface is a full metal stores zero, because the diffuse closure does not exist
there; a partial metal stores the same incident light as a dielectric, and the
consumer applies its diffuse colour and metalness at run time. glTF's
`metallicFactor` defaults to one, so a material that omits it is a full metal. A
bake warns for each target whose material is a full metal with no
metallic-roughness image, so an empty map has a stated cause.

## Alpha

A material's alpha is its base-colour factor alpha times its image alpha, then
reduced by its glTF alpha mode:

- `OPAQUE` ignores alpha; the surface is fully present.
- `MASK` compares alpha with `alphaCutoff` (default 0.5). The surface is present
  where alpha reaches the cutoff and absent below it.
- `BLEND` keeps alpha as a coverage weight.

Rays use that weight as follows:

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

### The alpha of a bake target

The rules above cover the surfaces that a ray meets. A target's own alpha does
not change its map: a texel stores the light that arrives there, at any alpha and
on both sides of a mask's cutoff. A renderer that multiplies the shaded colour by
alpha when it blends therefore applies the alpha once, and texture filtering at a
mask's edge reads light on both sides.

Set `settings.premultiplyAlpha` to true to store the light times the target's
alpha instead. Use it for a renderer that expects premultiplied values. A texel
that a mask cuts then holds zero.

```json
{
	"settings": { "premultiplyAlpha": true }
}
```

A full metal stores zero with either value, and the direction map does not depend
on the setting. The setting costs nothing at bake time.
[D-0024](../decisions/0024-target-alpha.md) records the default. [Fidelity
limits](fidelity-limits.md#a-bake-target-that-lets-light-through) compares both
values with Cycles.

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
- [D-0024: Store a target's light without its alpha](../decisions/0024-target-alpha.md)
- [D-0020: Read the Cycles Principled closure tables from one buffer](../decisions/0020-principled-closure-tables.md)

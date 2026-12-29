---
id: concepts/fidelity-limits
title: Fidelity limits
summary: "What the light-map payload carries, the cost bounds the baker chose, and the scene features still to come."
---

# Fidelity limits

A bake has three kinds of limit. Each one has a cause and a way to detect it.
The first is a property of the light-map payload. The second is a cost bound the
baker chose. The third is work that is not implemented yet.

No item here is a scope boundary for the tool. This page names what the bake
does today and what a scene must change to reach a different result.

## Inherent to the light-map contract

A texel stores diffuse radiance and one direction. It holds the irradiance
divided by pi and the single aggregate direction of the light that reaches the
surface. View-dependent specular light is not in that payload.

A consumer may carry specular in a separate payload, or compute it live, by its
own choice. The format does not require either; it only omits specular from this
payload.

This is a property of the format, not a gap in the baker. A specular payload
would need a different output, such as a reflection probe or a per-texel lobe
set.

Detect it: a specular highlight or a mirror reflection is absent from the
light-map payload. A separate payload or the consumer's live shading may show
one; that choice is outside this format.

## Cost bounds the baker chose

Each bound below trades fidelity for a bounded cost or for less noise. The
tracer counts the rays that the crossing cap ends. The texture store is silent:
the bake quantizes the source and does not report it. The clamp is off unless
the description sets it, and the manifest records its value.

### Sixteen transparent crossings on a shadow ray

Cause: the shadow march caps its loop on a deep stack, where the remaining
transmission is small. The pass-through branch of an indirect ray also stops
after the 17th crossing; the surface at the 17th is still shaded when chosen.
A partly clear surface and a smooth thin wall (`thinWall` with a roughness of
zero or close to it) both count as crossings.

Failure mode: a shadow path through 17 or more transparent surfaces drops the
light beyond the 16th crossing, so the shadow can be too dark. A shadow march
also stops when its accumulated transmission falls to `1e-4` or below. For the
indirect pass-through, a stack within the bound is exact in the mean; the
shadow march is conservative at the 17th. Below the cap both kinds of ray carry
the same transmission: the alpha complement of a partly clear surface, and the
tinted Fresnel transmittance of a smooth thin wall at the ray's own angle.

Detect it: the trace report counts every path and shadow ray that the cap ended
while it still carried light, in `capped_rays` for the radiance and again for the
direction map. A count above zero gives the bake warning `crossing_limit`. The counts are exact, and the same for any batch size. Zero means
that the cap removed nothing. A count above zero is the number of rays affected,
not the light lost: the tracer does not follow those rays to see what lies
beyond. A shadow ray that stops at the `1e-4` transmission floor is not counted.

Four tests pin the cap and its counts: `the_transparent_hit_cap_bounds_a_stack`
and `the_indirect_transparent_cap_bounds_a_stack` in
`crates/gpu/tests/textures.rs`, and
`the_report_counts_the_rays_that_the_crossing_limit_ends` and
`the_direction_pass_counts_the_rays_that_the_crossing_limit_ends` in
`crates/gpu/tests/light_paths.rs`.

### The indirect clamp

Cause: `indirectClamp` removes bright outliers from a page with few samples. A
value above zero limits each contribution that a path collects: when the sum of
its three channels passes three times the value, the whole colour is scaled down
to that sum. A light sample, a lamp that a bounced ray meets and a surface's
emission are separate contributions. The default is 0, which turns the clamp
off.

Failure mode: the light above the limit is lost, so the page is darker wherever
strong bounced light is part of the true result, such as near a lamp or a bright
wall. More samples do not bring it back.

The limit applies to the incident light over pi, without the receiving surface's
own colour, because that is what a texel stores. Blender limits the light after
it has multiplied by that colour. The same nonzero value therefore cuts
differently in the two programs, and more here the darker the receiver is. Only
a clamp of 0 in both compares like with like. Direct light, and the emission of
a surface that the texel sees without a bounce, are never clamped.

Detect it: bake again with `indirectClamp` 0 and compare the page means. The
tests `the_clamp_leaves_emission_seen_directly` in
`crates/gpu/tests/light_paths.rs` and
`the_indirect_estimator_matches_two_lights_of_one_kind` in
`crates/gpu/tests/estimator.rs` pin what the clamp limits.

### Eight-bit texture store

Cause: every material image is converted to eight-bit RGBA before sampling. The
texture path is smaller and faster at that precision.

Failure mode: a smooth gradient in base colour, roughness or alpha can band. A
16-bit or floating-point source loses its extra precision at the store.

Detect it: bake a smooth gradient that spans more than 256 levels. A contour
step marks the quantization. Bake a 16-bit source and an eight-bit copy of the
same image; the results match. The decode tests in `crates/core/src/scene.rs`
and the texture tests in `crates/core/src/texture.rs` and
`crates/gpu/tests/textures.rs` cover the eight-bit store. The quantization and
banding comparison has no automated test; the gradient comparison is a manual
check.

The consumer's image precision is its choice. The baker's trade-off is the
eight-bit store. A higher-precision texture path is not implemented yet.

## Lamps have no body

A lamp with a size emits from its surface but blocks nothing. A shadow ray and a
bounced ray both pass through every lamp, and each lamp on a bounced ray adds
its own light before the ray goes on to the surface behind. This is the
reference renderer's rule, not a cost bound: a lamp's size changes how soft its
shadows are and not how much light the room keeps. A lamp that must block light
needs a mesh.

A lamp's sphere may touch or cross a surface. A point inside the sphere sees the
whole emission in every direction, also from a spot, whose cone limits only the
light that leaves the sphere. Light from the part of the sphere behind the
surface does not arrive. Blender 5.3 defines the inside of a spot in the same
way, but a bounced ray that starts there finds the lamp only when it runs toward
the sphere's centre, so its texels inside a spot read 1 to 4 % low.

## A coat over a smooth pane

A shadow ray through a smooth thin wall keeps the closure's exact share, and a
`coatWeight` above zero lowers that share by the light that the coat reflects. A
bounced ray through the same pane loses the same light. Blender 5.3 takes the
coat off its bounced rays only: its shadow rays pass a coated pane as if it had
no coat.

The two programs therefore differ on direct light through a coated pane. For a
clear pane with an index of 1.5 and a full coat at its default index, the share
of a lamp's light that arrives is:

| Angle to the pane | tandoor | Blender 5.3 | Without a coat, both |
| --- | --- | --- | --- |
| About 0 degrees | 0.886 | 0.923 | 0.923 |
| 49 degrees | 0.845 | 0.895 | 0.895 |

In a room lit through such a pane, tinted by its base colour, the whole page is
1.8 to 2.9 % darker than Blender's. The two agree without the coat. The test
`a_coated_pane_passes_both_kinds_of_ray_alike` in
`crates/gpu/tests/light_paths.rs` holds the shadow ray and the bounced ray to one
share.

## Rough glass on a light sample

A light sample asks a surface for its value between two given directions. For
rough glass some pairs have a half vector by Snell's law and still no facet that
can refract the light from one to the other. tandoor gives those pairs no light,
so a light sample and a bounced ray read one function. Blender 5.3 gives them a
value that its own bounced rays never sample. It so adds light wherever a light
sample reaches rough glass: from a lamp, from an importance-sampled world, and
from an emissive mesh, which Blender samples as a light unless the material's
emission sampling is off.

The first table is Blender's value for a white glass sphere in an even light of
1. The sphere must not show, so every value is 1 in the exact answer. The sphere
is seen by a camera, as the mean over its disc at one seed. The floor is a small
dark patch under the sphere, baked over four seeds.

| Roughness | Blender, sphere, bounced rays alone | Blender, sphere, light samples | Blender, floor, light samples |
|---:|---:|---:|---:|
| 0.5 | 1.001 | 1.030 | 1.022 to 1.052 |
| 1.0 | 0.999 | 1.122 | 1.125 to 1.167 |

The second table is a closed grey room of 4 by 4 by 3 m with a rough glass box
of 1.2 m and one light of 2 by 2 m at the ceiling. The value is the mean of the
room's faces against Blender with the light as an emissive mesh and its emission
sampling off, which takes no light sample at all. The two programs then agree,
and Blender's own light samples move it away from that value.

| Light | tandoor, no box | tandoor, roughness 0.5 | tandoor, roughness 1 | Blender, no box | Blender, roughness 0.5 | Blender, roughness 1 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Area lamp | +0.03 % | +0.05 % | +0.09 % | -0.01 % | +0.62 % | +3.21 % |
| Emissive mesh | -0.05 % | -0.01 % | -0.01 % | +0.01 % | +0.64 % | +3.19 % |

Compare a scene with rough glass against Blender with emissive meshes in place
of the lamps and with their emission sampling off.

The test `each_lobe_evaluates_what_it_samples` in
`crates/core/src/closure/energy_tests.rs` checks every lobe for this, and
`a_white_body_vanishes_inside_a_lamp` and
`the_other_white_bodies_vanish_inside_a_lamp` in
`crates/gpu/tests/light_paths.rs` hold the bake to the exact answer.

## A bake target that lets light through

A target's texel stores the light that arrives there, whatever the target's own
alpha is ([D-0024](../decisions/0024-target-alpha.md)). A Cycles `DIFFUSE` bake
with the colour pass off stores the same: a block at an alpha of 0.4 reads 0.481
in both programs.

The two differ where the alpha is exactly zero, on a fully clear surface or on
the part that a mask cuts. Cycles writes zero there. Tandoor writes the light, so
that filtering at a mask's edge does not pull in black. Leave those texels out
when you compare the two pages.

`settings.premultiplyAlpha` true stores the light times the alpha. The same block
then reads 0.192. `scripts/visuals/bake_cycles.py` multiplies the Cycles page by
the target's alpha in that case. The setting does not change how the target's
alpha affects the light on other surfaces.

## Not yet implemented

The table lists unfinished work. The scene feature in the first column is what
triggers it. These items are planned work, not permanent limits.

| Scene feature | What the bake does today |
| --- | --- |
| An emissive surface that should light other surfaces | Emission is collected when a bounce path hits an emissive surface, attenuated by alpha, sheen and coat. Emissive surfaces are not in the light tree and are not directly sampled, and the primary surface's own emission is not added. |
| A normal map whose surface bumps must bend the baked light | The normal image is not loaded. A constant `normal` or `coatNormal` override in the description replaces the shading normal; a texture map does not change the result. |
| A sun with a non-zero angular size, so its shadow edge should soften | The input has no sun-angle field, and the sun is a delta directional light with no angular extent. A future sun-angle field, such as `angleDeg`, would express the trigger. |
| A point or spot light with a non-zero emitter radius, whose direction should spread across the texel | The radiance path uses the radius. The direction pass sums one delta direction per light and does not read a point or spot radius; an area light contributes its rectangle samples. |
| `KHR_materials_volume` absorption or interior thickness | The volume extension is not read. Transmission uses the Principled thin-wall or closed-glass closure. |

Closed glass refraction with back-face IOR inversion and RGB dispersion, and
the other general Principled layers, are implemented; see [Materials and
alpha](materials.md).

## Denoise

Denoise does not ship: the Phase 2 evaluation chose to keep the 1024-sample raw
page as the default and parity path rather than ship a denoiser
([D-0021](../decisions/0021-denoise-direction.md)). `settings.denoise` is
accepted, the manifest records `denoise: false`, and a warning states that no
denoiser runs.

## Next

- [Light maps](light-maps.md)
- [Materials and alpha](materials.md)
- [Direction maps](direction-maps.md)
- [Bake description](../reference/bake-description.md)

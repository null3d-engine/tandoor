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

Each bound below trades fidelity for a bounded cost. Both bounds are silent in
the current code: the bake drops the light beyond the cap or quantizes the
source, and it reports neither at bake time.

### Sixteen transparent crossings on a shadow ray

Cause: the shadow march caps its loop on a deep stack, where the remaining
transmission is small. The pass-through branch of an indirect ray also stops
after the 17th crossing; the surface at the 17th is still shaded when chosen.

Failure mode: a shadow path through 17 or more transparent surfaces drops the
light beyond the 16th crossing, so the shadow can be too dark. For the indirect
pass-through, a stack within the bound is exact in the mean; the shadow march is
conservative at the 17th.

Detect it: put 17 or more transparent surfaces in one shadow path and compare
the bake with a reference that has no cap. Two tests pin the cap:
`the_transparent_hit_cap_bounds_a_stack` and
`the_indirect_transparent_cap_bounds_a_stack` in
`crates/gpu/tests/textures.rs`. The bake does not count crossings in the
manifest; per-bake reporting of truncations is planned.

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

## Not yet implemented

Each item is unfinished work. The scene feature in the second column is what
triggers it. Emissive materials and the full light model are planned. These
items are planned work, not permanent limits.

| Scene feature | What the bake does today |
| --- | --- |
| An emissive material that should light the room | The emissive image is not loaded. The emissive factor is read and uploaded but not traced. The bake adds no emitted light; a light in the bake description is the light source. |
| A normal map whose surface bumps must bend the baked light | The bake reads the base-colour and metallic-roughness images only. A normal map does not change the result. |
| A sun with a non-zero angular size, so its shadow edge should soften | The input has no sun-angle field, and the sun is a delta directional light with no angular extent. A future sun-angle field, such as `angleDeg`, would express the trigger. |
| A point or spot light with a non-zero emitter radius, whose direction should spread across the texel | The radiance path uses the radius. The direction pass sums one delta direction per light and does not read a point or spot radius; an area light contributes its rectangle samples. |
| A glass bounce that should carry a refracted lobe | Transparent surfaces pass a share of the light straight through; the path does not bend at the surface. Glossy reflection is traced to `glossyBounces`. |

## Next

- [Light maps](light-maps.md)
- [Materials and alpha](materials.md)
- [Direction maps](direction-maps.md)
- [Bake description](../reference/bake-description.md)

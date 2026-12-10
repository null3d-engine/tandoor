---
id: concepts/direction-maps
title: Direction maps
summary: "What the direction EXR holds, how its light weights are formed, and how it is written and compared."
---

# Direction maps

A light map gives the strength of the light at a surface. A direction map gives
the way that light arrives. The bake writes one unit vector for each covered
texel, toward the aggregate light at that point.

The direction is a diffuse direction. A consumer may shade a diffuse response
from it and carry specular light in a separate payload or compute it live, by
its own choice. The [fidelity
limits](fidelity-limits.md#inherent-to-the-light-map-contract) page states the
format's property.

## What the map holds

The direction EXR is linear RGB float, in the scene's world frame (glTF y-up).
The first row is v = 0. A texel whose contributing lights cancel stores a zero
vector; the manifest counts those texels. The bake stores the raw normalized
sum. The consumer mirrors a vector that points below the surface and leans a
near-parallel vector toward the normal; those steps belong to the consumer, not
the bake.

The consumer samples the radiance map for the light's strength and the direction
map for its arrival direction, then shades the surface's diffuse response. The
bake has already applied the per-light weights, so the consumer does not reapply
them.

## Weights

Each light that reaches the texel contributes a weighted vector. The weight is
the light's intensity, the luminance of its colour, the Lambert cosine, the
distance falloff, the spot cone and the area emitter. The bake sums the weighted
vectors and normalizes the sum.

Each light's range cut is on by default;
`rangeCut: false` in the description reads every light as unbounded. The Null3D
direction tool implements this definition; the parity section below treats it
as one independent validator.

The direction light set is the description's named set when it names one;
otherwise it is the page's selected rig, in page order after the group filter. A
named subset is deliberate and independent of the page's light groups: a page
can build its direction from a subset of the lights that shape its radiance.

## Page placement

A page may carry an optional `placement`, a row-major 4x4 matrix that maps the
page's GLB frame to the consumer's world. Its translation is the last column and
its bottom row is `[0, 0, 0, 1]`, using the column-vector convention as glTF
does. It applies after every per-prop transform in the GLB: the bake rotates
each direction by the placement's rotation and renormalises it. Only the
rotation matters. Translation never moves a direction, and a uniform scale
cancels in the renormalisation. The recorded matrix keeps its uniform scale and
translation; the applied map is the normalised rotation. A consumer that applies
the recorded matrix itself must normalise the resulting direction, because the
matrix may carry one uniform scale.

The upper-left 3x3 must be a rotation times one uniform scale. A shear, a
non-uniform scale and a reflection are named errors, because they would tilt or
flip a unit vector; all sixteen values must be finite. Validation rejects the
matrix before the device is opened.

Radiance is unaffected. It is a UV-based quantity, independent of the frame, so
the radiance EXR is byte-identical with or without a placement. The placement
exists so that the direction map is in the same frame as the consumer's world.

## Size and audit

The direction side defaults to half the page side; a 2048 page gives 1024.
`direction.size` overrides it, from 1 to 4096.

The input audit includes the direction size in its sampled sizes. Charts that
are disjoint on the radiance page can share a texel at the direction size, so
the audit must test that size as well.

## Output and command line

The direction EXR is written beside the radiance EXR when the description has a
`direction` block. `--direction` with no value writes
`<stem>-direction.exr`; `--direction PATH` writes the exact file. A direction
choice without a description's direction set is refused. The manifest records
the file, size, range cut, resolved lights, covered texels, zero vectors and
share, rays and seconds.

## Parity

The Null3D tool is one independent validator. On the demo's agreeing
configuration (shadow-casting lights, opaque scene) the measured median angle is
0.17 degrees and the p99 is 0.40 degrees; the gate is a median of at most 1
degree and a p99 of at most 5 degrees.

The tool has no shadowless-light flag and no alpha handling. Tandoor uses the
radiance pass's visibility instead: a shadowless light contributes in full, and
a shadow ray keeps the transmitted share through a transparent surface. The
parity run reports the texels where the tool differs separately, so the tool's
two gaps are visible and are not counted as bake error.

## Next

- [Light maps](light-maps.md)
- [Fidelity limits](fidelity-limits.md)
- [Bake description](../reference/bake-description.md)
- [Manifest](../reference/manifest.md)
- [D-0017: Direction contract](../decisions/0017-direction-contract.md)

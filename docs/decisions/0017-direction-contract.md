# D-0017: Direction contract

- Date: 2026-12-10
- Status: accepted; implementation follows after the current slices land

## Decision

At each texel the bake builds a geometry-weighted sum toward the lights that
reach the texel. A light's weight is its luminance, Lambert cosine, distance,
spot cone and area; each light's range cut is on by default. `rangeCut: false`
reads every light as unbounded.

The older construction, which sums each light's direct luminance with no range
cut, is retained only as a comparison and rollback mode. It is not the default
contract.

Tandoor computes direction in the same pass as radiance, with the same scene,
structures, shadow visibility and world frame. The direction light set is the
description's named set when it names one; otherwise it is the page's selected
rig, in page order after the group filter. A named subset is deliberate and
independent of the page's light groups: a page can build its direction from a
subset of the lights that shape its radiance. The two maps therefore share a
frame and visibility; a named subset is not a disagreement.

One independent validator is the Null3D direction tool. The parity tolerance is
a median angle of 1 degree and a p99 of 5 degrees, with the same zero-length
policy: mirror a vector that points below the surface, and lean a near-parallel
vector toward the surface normal.

Visibility is the radiance pass's visibility. A light that casts no shadow
contributes in full. A shadow ray passes through a transparent surface with the
surface's alpha removed from its share. A validator that always shadows and
treats every surface as opaque reports different texels; those differences are
recorded separately and are not bake error.

The direction side defaults to half the page side. The input audit includes that
sampled size, because charts that are disjoint at the page side can share a
texel at the direction side.

Directions are in world space after placement. A page may carry one placement
matrix that maps the page's GLB frame to the consumer's world; it applies after
every per-prop transform the GLB carries. A prop baked in its own frame must be
rotated, by the bake's page placement or by the consumer's loader.

## Confirmation (2026-12-10)

The owner confirmed this contract on 2026-12-10. A consumer that carries
direction payloads must bake them in world space, or apply the page placement,
and must state its visibility rules.

## Reason

Correctness and fidelity. The contract follows the range-cut and visibility
definition rather than an older map, so the direction a consumer receives
matches the light the consumer applies. Computing both maps in one pass keeps them in one frame and
one visibility model, even when the direction set is a deliberate subset. The
direction level is half the radiance page, so the audit has to test that
sampled size as well as the page itself.

## Consequence

A consumer receives radiance and direction from one trace, in one frame. A
validator can disagree only within the angle tolerance. The rollback mode exists
for comparison, not as a second contract.

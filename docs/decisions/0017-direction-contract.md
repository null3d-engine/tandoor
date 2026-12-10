# D-0017: Direction contract

- Date: 2026-12-10
- Status: accepted; implementation follows after the current slices land

## Decision

Direction follows the engine's live-light behaviour. At each texel the bake
builds a geometry-weighted sum toward the lights that reach the texel. A light's
weight is its luminance, Lambert cosine, distance, spot cone and area; each
light's range cut is on. This matches the Null3D direction tool's default
definition, which is the reference.

The older construction, which sums each light's direct luminance with no range
cut, is retained only as a comparison and rollback mode. It is not the default
and not the shipped contract.

Tandoor computes direction in the same pass as radiance, with the same scene,
structures, shadow visibility and world frame. The direction light set is the
description's named set when it names one; otherwise it is the page's selected
rig, in page order after the group filter. A named subset is deliberate and
independent of the page's light groups: a page can build its direction from a
subset of the lights that shape its radiance. The two maps therefore share a
frame and visibility; a named subset is not a disagreement. The Null3D tool
remains the independent validator. The parity tolerance is a median angle of 1
degree and a p99 of 5 degrees, with the same zero-length policy: mirror a vector
that points below the surface, and lean a near-parallel vector toward the
surface normal.

The Null3D tool has no shadowless-light flag and no alpha handling. Tandoor
follows the engine's visibility: a light that casts no shadow contributes in
full, and a shadow ray passes through a transparent surface with the surface's
alpha removed from its share. The parity run reports the texels where the tool
differs separately; these are Null3D tool needs.

Direction resolution is 1024, half the shipped 2048 radiance page. The input
audit must include that sampled size, because charts that are disjoint at 2048
can share a texel at 1024.

The comparison reference is the game's next fresh bake on the fixed charts, not
the current map. The current map's black spots were chart faults, and the input
audits now refuse them.

Directions are in world space after placement. A prop baked in its own frame
must be rotated, or the loader must rotate it. The package requirements state
this.

## Reason

Correctness and fidelity. The constraint is that the game's current look is not
the target; it is being rebuilt on fixed charts. The contract therefore follows
the engine's live-light definition and the Null3D tool, not the old map.

Computing both maps in one pass keeps them in one frame and one visibility
model, even when the direction set is a deliberate subset. The direction level
is half the radiance page, so the audit has to test that sampled size as well as
the page itself.

## Consequence

A consumer receives radiance and direction from one trace, in one frame. The
independent validator can disagree only within the angle tolerance. The rollback
mode exists for comparison, not as a second shipped contract.

## Open need

Implementation starts after the current slices land. The first comparison is the
game's next fresh bake on the fixed charts; the current map is not a reference.

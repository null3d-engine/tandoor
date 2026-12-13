# D-0011: Parity first, speed after it

- Date: 2026-12-10
- Status: accepted

## Decision

Parity at the reference renderer's bounce depth, at a high sample count and
without a denoiser, is Phase 1's first gate. Denoise and speed work start only
after it passes. A later sign-off may use fewer samples with the denoiser, once
the bias gate has passed.

## Reason

Speed is the reason to replace Blender; parity is the condition. A faster baker
that changes the light is not a drop-in replacement. The bias gate is measured
without the denoiser, because denoising changes values and would hide a bias.

## The reference quantity

Parity is measured against the reference map's quantity: Blender's `DIFFUSE`
pass with the `INDIRECT` filter, which holds no glossy transport. The baker's
default traces that quantity. Full transport is a named opt-in
(`settings.specularTransport`), not the parity target; a full-transport map and
a diffuse-indirect reference measure different quantities, so their difference
is not a bias reading. The fixtures and the site bakes set the opt-in
explicitly, so their descriptions stay self-describing.

*Added 2026-12-13: the shipped-page comparison showed that an unconditional
specular term made every page brighter than the diffuse-only reference. The
default now names the reference's quantity, and the richer mode is opt-in.*

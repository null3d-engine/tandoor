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
pass with the `INDIRECT` filter and caustics on. The baker's default carries
the one specular reflection at each hit and no specular continuation, the
caustics-on component. Diffuse transport only is the caustics-off diagnostic
(`settings.specularTransport` false); the full look is `specularTransport` true
with an explicit `glossyBounces` depth above zero. The full look is not the
parity target: a full-look map and a diffuse-indirect reference measure
different quantities, so their difference is not a bias reading. The fixtures
and the site bakes set the full-look depth explicitly, so their descriptions
stay self-describing.

The reference's indirect clamp is the Blender scene value. Cycles applies one
times-three conversion to it, so the effective L1 limit is three times the
description's value; the baker carries the scene value and applies the same
conversion, and zero disables the clamp. The default is zero, so a parity bake
is unclamped unless its description asks for a clamp. A value above zero does
not reproduce the reference's cut, because Cycles includes the receiving
surface's colour in the value it limits and the baker does not. D-0023 records
the default, the clamped quantity and the measured difference.

*Added 2026-12-13: the shipped-page comparison showed that the full look made
every page brighter than the diffuse-only reference, and the component bakes
showed the reference's caustics are the one-reflection term. The default now
names the reference's quantity; the full look remains an explicit opt-in.*

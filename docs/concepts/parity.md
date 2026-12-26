---
id: concepts/parity
title: Parity with Cycles
summary: "What parity means for tandoor, the reference quantity, the Phase 1 gate status and the bars that remain reference-limited or unassessed."
---

# Parity with Cycles

tandoor replaces Blender's Cycles light-map bake without changing the light.
Parity has a defined meaning, not byte or pixel equality with Cycles: the same
scene, lights, bake settings and light-map meaning, with results that agree
within the reference's measured error.

## The reference quantity

Parity is measured against the reference map's quantity: Blender Cycles 5.3's
`DIFFUSE` pass with the `INDIRECT` filter and caustics on
([D-0011](../decisions/0011-parity-first.md)). The default bake carries one
specular reflection at each hit and no specular continuation
(`glossyBounces: 0`), the caustics-on component that this reference carries.

A full-look bake (`specularTransport: true` with an explicit `glossyBounces`
depth above zero) measures more light than a diffuse-indirect reference. A
full-look map and a diffuse-indirect reference therefore measure different
quantities, and their difference is not a parity reading.

## Parity status

The Phase 1 parity gate passed under
[D-0011](../decisions/0011-parity-first.md) on the owner's recorded acceptance
rule: the equal-sample probe and the matched-sample comparison. The aggregate
model-equality check passes against the converged Cycles reference at the
reference's settings. The pass is on that aggregate rule; it is not a clean
pass of every bar, and it is not byte equality with Cycles.

These properties of the result stay stated:

- **Reference-limited bars.** On some channels the reference's own measured
  error is above half the bar. The channel-mean, per-texel median and
  percentile, and block-mean population bars cannot be judged on those
  channels.
- **Individual blocks.** Some individual 64 by 64 blocks remain judgeably off
  the 0.5 per cent block-mean bar on the accepted half-bar rule. The block gate
  is informative only; the frozen allowance was not changed and no threshold
  was tuned.
- **Physical body bar.** The 3 per cent room-body bar is defined against the
  physical target, not the Cycles reference, and is not assessed by the Phase
  1 gate.
- **Per-group readings.** Per-group comparisons are descriptive. The parity bar
  is aggregate.
- **Encoded file and caustics.** The encoded mechanical gate and the caustic
  share are inside their bars.
- **Full look.** A full-look map is not compared with a diffuse-indirect
  reference as parity, for the reason above.

The reference maps and the gate measurements are not part of this repository;
this page states the method and the status. The public demo measurements on the
[performance page](../reference/performance.md) are a separate set of figures.

## Determinism

The same inputs, seed and GPU give the same radiance EXR and direction EXR bit
for bit. Samples are never split across threads, sampling is deterministic and
hit ties follow the deterministic rule described in [Light-map baking
features](features.md#deterministic-hit-resolution). Different GPUs or drivers
are outside the guarantee.

## Denoise

No denoiser ships. The owner's decision after the Phase 2 evaluation keeps the
1024-sample raw page as the default and parity path
([D-0021](../decisions/0021-denoise-direction.md)). Parity comparisons are
measured without a denoiser by design (D-0011). `settings.denoise` is accepted
for forward compatibility, the manifest records `denoise: false`, and a warning
states that no denoiser runs.

## Limits and next steps

The [fidelity limits](fidelity-limits.md) page states what the light-map format
cannot carry, the cost bounds and the scene features not implemented yet. The
[feature reference](features.md) is the complete catalogue of what the bake
does.

- [D-0011: Parity first, speed after it](../decisions/0011-parity-first.md)
- [D-0021: Denoise direction after the Phase 2 evaluation](../decisions/0021-denoise-direction.md)
- [Performance](../reference/performance.md)
- [Fidelity limits](fidelity-limits.md)
- [Light-map baking features](features.md)
